//! The first process of a koppi. It holds each program that starts in the koppi until the log outside
//! has it, so there is no way around the log. The user of the koppi has root there, but the kernel
//! does not let anybody in a container kill or debug its first process, and with it the koppi ends.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicI32, Ordering};

use serde_json::json;

/// The most of one command line that the log gets.
const LONGEST: usize = 16 << 10;

const NEW_LISTENER: libc::c_ulong = 1 << 3;
const NOTIFY: u32 = 0x7fc0_0000;
const ALLOW: u32 = 0x7fff_0000;
const KILL: u32 = 0x8000_0000;
const NO_SUCH_CALL: u32 = 0x0005_0000 | libc::ENOSYS as u32;
const RECEIVE: u64 = 0xc050_2100;
const SEND: u64 = 0xc018_2101;
#[cfg(target_arch = "x86_64")]
const ARCH: u32 = 0xc000_003e;
#[cfg(target_arch = "aarch64")]
const ARCH: u32 = 0xc000_00b7;

/// `struct seccomp_notif` of the kernel.
#[repr(C)]
#[derive(Default)]
struct Request {
    id: u64,
    pid: u32,
    flags: u32,
    number: i32,
    arch: u32,
    instruction: u64,
    args: [u64; 6],
}

/// `struct seccomp_notif_resp`.
#[repr(C)]
struct Reply {
    id: u64,
    value: i64,
    error: i32,
    flags: u32,
}

/// Those that podman gives to a container: CHOWN, DAC_OVERRIDE, FOWNER, FSETID, KILL, SETGID, SETUID,
/// SETPCAP, NET_BIND_SERVICE, SYS_CHROOT and SETFCAP.
const CAPABILITIES: [libc::c_int; 11] = [0, 1, 3, 4, 5, 6, 7, 8, 10, 18, 31];

static CHILD: AtomicI32 = AtomicI32::new(0);

extern "C" fn forward(signal: libc::c_int) {
    let child = CHILD.load(Ordering::Relaxed);
    if child > 0 {
        // SAFETY: kill is safe in a signal handler.
        unsafe { libc::kill(child, signal) };
    }
}

/// Runs `command`, which becomes the user of the koppi, and gives its exit code. `trail` leads to
/// the log.
pub fn run(command: &mut Command, trail: UnixStream) -> Result<i32, String> {
    let failed = |err: std::io::Error| err.to_string();
    // SAFETY: plain calls without memory. The caller has the capabilities from podman.
    unsafe {
        libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
        let handler = forward as extern "C" fn(libc::c_int) as libc::sighandler_t;
        libc::signal(libc::SIGTERM, handler);
        libc::signal(libc::SIGHUP, handler);
        if libc::isatty(0) == 0 {
            libc::signal(libc::SIGINT, handler);
        }
    }
    let (mut mine, theirs) = UnixStream::pair().map_err(failed)?;
    let watch = std::thread::spawn(move || {
        let done = listener(&mut mine).and_then(|listener| hold(&listener, trail));
        // Without the log there is no koppi.
        eprintln!("koppi: the koppi ends: {}", done.err().unwrap_or_default());
        std::process::exit(1)
    });
    // SAFETY: only system calls between fork and exec.
    unsafe {
        command.pre_exec(move || {
            let fd = filter()?;
            let mut text = [0; 8];
            text[..4].copy_from_slice(&fd.to_ne_bytes());
            text[4..].copy_from_slice(&libc::getpid().to_ne_bytes());
            let mut theirs = &theirs;
            theirs.write_all(&text)?;
            // The first process has it now.
            theirs.read_exact(&mut [0])?;
            libc::close(fd);
            // The rest of the koppi cannot get these back, also not with sudo.
            // A virtual machine begins with all of them.
            for capability in (0..64).filter(|each| !CAPABILITIES.contains(each)) {
                let has = libc::prctl(libc::PR_CAPBSET_READ, capability, 0, 0, 0) == 1;
                if has && libc::prctl(libc::PR_CAPBSET_DROP, capability, 0, 0, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let child = command.spawn().map_err(failed)?.id() as i32;
    CHILD.store(child, Ordering::Relaxed);
    drop(watch);
    loop {
        let mut status = 0;
        // SAFETY: status is valid. This also takes those whose parent is gone.
        let pid = unsafe { libc::waitpid(-1, &mut status, 0) };
        if pid == child {
            return Ok(if libc::WIFSIGNALED(status) {
                128 + libc::WTERMSIG(status)
            } else {
                libc::WEXITSTATUS(status)
            });
        }
        if pid < 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            return Err("the command is gone".into());
        }
    }
}

/// In the child: from here on, the kernel asks before each exec of it and of all its children.
fn filter() -> std::io::Result<RawFd> {
    let line = |code: u32, yes: u8, no: u8, k: u32| libc::sock_filter {
        code: code as u16,
        jt: yes,
        jf: no,
        k,
    };
    let load = libc::BPF_LD | libc::BPF_W | libc::BPF_ABS;
    let equal = libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K;
    let at_least = libc::BPF_JMP | libc::BPF_JGE | libc::BPF_K;
    let give = libc::BPF_RET | libc::BPF_K;
    let mut lines = [
        line(load, 0, 0, 4),
        line(equal, 1, 0, ARCH),
        // The calls of a 32-bit program have other numbers.
        line(give, 0, 0, KILL),
        line(load, 0, 0, 0),
        line(at_least, 3, 0, 0x4000_0000),
        line(equal, 3, 0, libc::SYS_execve as u32),
        line(equal, 2, 0, libc::SYS_execveat as u32),
        line(give, 0, 0, ALLOW),
        line(give, 0, 0, NO_SUCH_CALL),
        line(give, 0, 0, NOTIFY),
    ];
    let program = libc::sock_fprog {
        len: lines.len() as u16,
        filter: lines.as_mut_ptr(),
    };
    // SAFETY: the program lives until the call returns.
    let fd = unsafe { libc::syscall(libc::SYS_seccomp, 1, NEW_LISTENER, &raw const program) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(fd as RawFd)
}

/// Takes the listener out of the child, which cannot send it: it is before its exec.
fn listener(child: &mut UnixStream) -> Result<OwnedFd, String> {
    let mut text = [0; 8];
    child
        .read_exact(&mut text)
        .map_err(|err| format!("no filter: {err}"))?;
    let [a, b, c, d, e, f, g, h] = text;
    let (fd, pid) = (
        i32::from_ne_bytes([a, b, c, d]),
        i32::from_ne_bytes([e, f, g, h]),
    );
    let failed = |what: &str| format!("{what}: {}", std::io::Error::last_os_error());
    // SAFETY: both calls give a new descriptor or -1.
    let own = unsafe {
        let process = libc::syscall(libc::SYS_pidfd_open, pid, 0);
        if process < 0 {
            return Err(failed("pidfd_open"));
        }
        let process = OwnedFd::from_raw_fd(process as RawFd);
        let own = libc::syscall(libc::SYS_pidfd_getfd, process.as_raw_fd(), fd, 0);
        if own < 0 {
            return Err(failed("pidfd_getfd"));
        }
        OwnedFd::from_raw_fd(own as RawFd)
    };
    child.write_all(b".").map_err(|err| err.to_string())?;
    Ok(own)
}

fn hold(listener: &OwnedFd, mut trail: UnixStream) -> Result<(), String> {
    loop {
        let mut request = Request::default();
        // SAFETY: the kernel writes one Request, whose size is in the number of the call.
        let done = unsafe { libc::ioctl(listener.as_raw_fd(), RECEIVE as _, &raw mut request) };
        if done != 0 {
            let err = std::io::Error::last_os_error();
            match err.raw_os_error() {
                // The process was killed before it was read.
                Some(libc::EINTR | libc::ENOENT) => continue,
                _ => return Err(format!("the filter: {err}")),
            }
        }
        let line = format!("{}\n", describe(&request));
        trail
            .write_all(line.as_bytes())
            .map_err(|err| format!("the log: {err}"))?;
        let mut answer = [0];
        trail
            .read_exact(&mut answer)
            .map_err(|err| format!("the log: {err}"))?;
        let goes = answer[0] == b'y';
        let reply = Reply {
            id: request.id,
            value: 0,
            error: if goes { 0 } else { -libc::EPERM },
            flags: u32::from(goes),
        };
        // An error means that the process is gone, and its exec with it.
        // SAFETY: the kernel reads one Reply.
        unsafe { libc::ioctl(listener.as_raw_fd(), SEND as _, &raw const reply) };
    }
}

fn describe(request: &Request) -> serde_json::Value {
    let pid = request.pid;
    let (path, list) = if i64::from(request.number) == libc::SYS_execveat {
        (request.args[1], request.args[2])
    } else {
        (request.args[0], request.args[1])
    };
    let mut args = Vec::new();
    let mut program = String::new();
    if let Ok(memory) = File::open(format!("/proc/{pid}/mem")) {
        program = text(&memory, path);
        let mut size = 0;
        for index in 0.. {
            let mut pointer = [0; 8];
            let at = list.wrapping_add(index * 8);
            if size > LONGEST || memory.read_exact_at(&mut pointer, at).is_err() {
                break;
            }
            match u64::from_ne_bytes(pointer) {
                0 => break,
                pointer => args.push(text(&memory, pointer)),
            }
            size += args.last().map_or(0, String::len) + 1;
        }
    }
    let directory = std::fs::read_link(format!("/proc/{pid}/cwd")).unwrap_or_default();
    let user = std::fs::metadata(format!("/proc/{pid}")).map_or(u32::MAX, |data| data.uid());
    json!({
        "pid": pid,
        "root": user == 0,
        "directory": directory.to_string_lossy(),
        "program": program,
        "args": args,
    })
}

/// The text at an address, up to its zero.
fn text(memory: &File, at: u64) -> String {
    let mut out = Vec::new();
    let mut at = at;
    while out.len() < LONGEST {
        // Not over the end of a page: the next one may not be there.
        let mut part = [0; 256];
        let most = 256 - (at % 256) as usize;
        let Ok(size) = memory.read_at(&mut part[..most], at) else {
            break;
        };
        let part = &part[..size];
        if let Some(end) = part.iter().position(|byte| *byte == 0) {
            out.extend_from_slice(&part[..end]);
            break;
        }
        if size == 0 {
            break;
        }
        out.extend_from_slice(part);
        at += size as u64;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A program of root that runs before the koppi is open.
/// This is the first process of a virtual machine, not of a container.
pub fn is_machine() -> bool {
    std::fs::read_to_string("/proc/cmdline").is_ok_and(|line| line.contains("init=/init.krun"))
        && std::process::id() == 1
}

/// The kernel of a machine is only of this koppi, so root could let it start programs that the log does
/// not get, such as one for a core file. In a container podman closes these.
pub fn close_kernel() -> Result<(), String> {
    prepare(
        "ip link set lo up
        for dir in /proc/sys /proc/sysrq-trigger /proc/irq /proc/bus; do
            [ ! -e \"$dir\" ] || { mount --bind \"$dir\" \"$dir\" && mount -o remount,bind,ro \"$dir\"; } || exit 1
        done
        # The directory of /tmp that the computer has too stays, on the new /tmp.
        own=${KOPPI_TMP:-} is=
        [ -z \"$own\" ] || { mkdir -p /run/koppi-tmp && mount --bind \"$own\" /run/koppi-tmp && is=1; }
        mount -o remount,ro /sys && mount -t tmpfs -o mode=1777,nosuid,nodev tmp /tmp || exit 1
        [ -z \"$is\" ] || { mkdir \"$own\" && mount --bind /run/koppi-tmp \"$own\" && umount /run/koppi-tmp; }",
        &[],
    )
}

/// Ends the virtual machine with this exit code.
pub fn stop_machine(code: i32) -> ! {
    // SAFETY: the descriptor is open; the others are plain calls.
    unsafe {
        if let Ok(root) = File::open("/") {
            // libkrun gives the code to its own process (`KRUN_EXIT_CODE_IOCTL`).
            libc::ioctl(root.as_raw_fd(), 0x7602, code);
        }
        libc::sync();
        libc::reboot(libc::RB_AUTOBOOT);
    }
    std::process::exit(code)
}

pub fn prepare(script: &str, args: &[&str]) -> Result<(), String> {
    let done = Command::new("sh")
        .args(["-c", script, "sh"])
        .args(args)
        .stdin(Stdio::null())
        .status()
        .map_err(|err| format!("sh: {err}"))?;
    done.success()
        .then_some(())
        .ok_or_else(|| "the user of the koppi could not be made".into())
}
