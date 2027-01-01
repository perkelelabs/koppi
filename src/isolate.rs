//! `koppi`: a command in a container of its own that sees one project, and `koppi ask`,
//! with which it gets one secret at a time when the user says yes outside. See docs/isolation.md.

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, IsTerminal, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::audit::{self, Log, Stops};
use crate::http::Head;
use crate::rights::{self, Rights};
use crate::{clipboard, entry, git, judge, net, tools};

type Result<T> = std::result::Result<T, String>;

/// The variable with the name of an agent in its koppi.
pub const AGENT: &str = "KOPPI_AGENT";
/// Where a koppi has the socket for its questions.
pub const ASK: &str = "/run/koppi/ask";
/// What a project may have: in its directory, and in those above it. The koppi sees it and cannot change it.
const CONFIG: &str = "koppi.toml";
/// Below the home: for all koppis of this computer. Not in ~/dev, which other computers can share.
const OWN_CONFIG: &str = ".config/koppi/koppi.toml";
/// The files that the user said yes to. No koppi sees this.
const APPROVED: &str = ".local/state/koppi/approved";
/// The programs of a koppi that stand in for those outside.
const TOOLS: &str = "/run/koppi/bin";
/// Of a koppi, below its own directory: where the user gives it more.
const CONTROL: &str = "control";
/// `pass <name>` and `pass show <name>` work in a koppi as they do outside.
const PASS: &str = "#!/bin/sh\n[ \"$1\" = show ] && shift\nexec koppi ask pass \"$@\"\n";
/// So does `tokenhub lease <provider> [<account>] --print-token`.
const TOKENHUB: &str = r#"#!/bin/sh
fail() { echo "tokenhub: a koppi only has: tokenhub lease <provider> [<account>] --print-token" >&2; exit 2; }
[ "$1" = lease ] || fail
shift
which= print=
for word; do
    case $word in
        --print-token) print=1 ;;
        -*) fail ;;
        *) which=${which:+$which/}$word ;;
    esac
done
[ -n "$which" ] && [ -n "$print" ] || fail
exec koppi ask token "$which"
"#;
/// `mailbox` and `web3` run outside: see `tools`.
const BROKER: &str = "#!/bin/sh\nexec koppi tool \"${0##*/}\" \"$@\"\n";
/// The images of the clipboard, and text into it: see `clipboard`.
const WL_PASTE: &str = "#!/bin/sh\nexec koppi clipboard \"$@\"\n";
const WL_COPY: &str = "#!/bin/sh\nexec koppi copy \"$@\"\n";
const AGENTLEMAN: &str = r#"#!/bin/sh
[ "$1" = launch ] && { shift 2; exec "$@"; }
exec koppi tool agentleman "$@"
"#;
/// Static programs that koppis get: the command lines of MCP servers, which reach theirs with `koppi mcp`.
const CLIENTS: &str = ".local/share/mcpd/bin";
/// An answer is a secret, not a file.
const LONGEST: u64 = 1 << 20;
/// A question that nobody answered.
const PATIENCE: Duration = Duration::from_secs(30 * 60);

/// Where Codex has its model.
const CODEX_HOSTS: [&str; 1] = ["chatgpt.com"];

// --- pure logic ---

/// One directory of the computer in the koppi.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mount {
    pub from: String,
    pub to: String,
    pub writes: bool,
}

impl Mount {
    fn new(from: &Path, to: &str, writes: bool) -> Self {
        Self {
            from: from.to_string_lossy().into_owned(),
            to: to.to_owned(),
            writes,
        }
    }
}

/// The user, and how many other numbers podman has for users and groups.
#[derive(Clone, Copy, Debug)]
pub struct Ids {
    pub uid: u32,
    pub gid: u32,
    pub uids: u32,
    pub gids: u32,
}

/// How much of the home a koppi has. It is a container in each case.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// One project, and what its rights name.
    Project,
    /// All of `~/dev`.
    Projects,
    /// The home itself, with the keys and logins in it.
    Home,
}

impl Reach {
    /// What the user has to know before the start.
    fn warning(self) -> Option<&'static str> {
        match self {
            Self::Project => None,
            Self::Projects => Some("the agent can read and change all projects in ~/dev"),
            Self::Home => {
                Some("the agent can read and change all your files, also keys and logins")
            }
        }
    }
}

/// Runs as root in a new koppi: the user of the image becomes `agent`. What the koppi installs is gone with it, but not its home.
const START: &str = r#"
id -un "$1" >/dev/null 2>&1 || useradd -M -U -u "$1" -s /usr/bin/zsh agent || exit 1
user=$(id -un "$1") && { [ "$user" = agent ] || {
    usermod -l agent "$user" && groupmod -n agent "$(id -gn "$1")"
}; } || exit 1
rm -f /etc/sudoers.d/* && echo 'agent ALL=(ALL) NOPASSWD:ALL' > /etc/sudoers.d/agent && chmod 440 /etc/sudoers.d/agent
printf 'Defaults env_keep += "http_proxy https_proxy HTTP_PROXY HTTPS_PROXY no_proxy NO_PROXY"\n' >> /etc/sudoers.d/agent
# The rules and settings of the user name these places.
# The paths are those of outside, so that a conversation or a git worktree is the same one on both sides.
ln -sfn "$3" /w && ln -sfn "$2/dev" /p
[ "$2" = /home/agent ] || [ -e /home/agent ] || ln -s "$2" /home/agent
# The hooks of the agents name this one, and it tells the one outside.
ln -sfn /run/koppi/bin/agentleman /usr/local/bin/agentleman
# Podman in the koppi is that of the user, in a user namespace of its own. Its containers have the network of the koppi,
# so they reach what the koppi may reach. With the capability on the file, and not as root, the kernel lets
# newuidmap write the numbers: the koppi has no CAP_SYS_ADMIN.
if [ -x /usr/bin/newuidmap ]; then
    chmod u-s /usr/bin/newuidmap /usr/bin/newgidmap
    setcap cap_setuid+ep /usr/bin/newuidmap && setcap cap_setgid+ep /usr/bin/newgidmap
    printf 'agent:1:%s\nagent:%s:60000\n' "$(($1 - 1))" "$(($1 + 1))" | tee /etc/subuid > /etc/subgid
    mkdir -p /etc/containers/containers.conf.d
    printf '[containers]\nnetns="host"\ncgroups="disabled"\n[engine]\ncgroup_manager="cgroupfs"\nevents_logger="file"\n' \
        > /etc/containers/containers.conf.d/koppi.conf
fi
[ -n "$4" ] || install -d -m 700 -o "$1" "/run/user/$1"
usermod -d "$2" agent > /dev/null 2>&1
if [ -e "$2/.local/bin/.koppi" ]; then
    # The whole home is here: this directory is one of the koppi, in the place of the programs of the computer.
    find /usr/local/bin -mindepth 1 -maxdepth 1 -exec ln -sfn -t "$2/.local/bin" {} + && chown -R -h agent:agent "$2/.local/bin"
else
    mkdir -p "$2/.local" && ln -sfn /usr/local/bin "$2/.local/bin" && chown -h agent:agent "$2/.local" "$2/.local/bin"
fi
"#;

/// After [`START`], before the first process becomes systemd: what each service needs, the ports, and the systemd
/// of the user. With the whole home, the services of the computer in it must not run a second time.
const SERVICES: &str = r#"
mkdir -p /etc/systemd/system.conf.d /etc/systemd/system/multi-user.target.wants /var/lib/systemd/linger || exit 1
printf '[Manager]\nDefaultEnvironment=%s\n' "$3" > /etc/systemd/system.conf.d/koppi.conf || exit 1
cat > /etc/systemd/system/koppi-ports.service << END || exit 1
[Unit]
Description=The ports of the koppi, which lead to the one outside
[Service]
User=agent
ExecStart=/run/koppi/bin/koppi ports "$4"
StandardOutput=null
Restart=always
END
ln -sfn ../koppi-ports.service /etc/systemd/system/multi-user.target.wants/koppi-ports.service || exit 1
if [ -e "$2/.local/bin/.koppi" ]; then
    mkdir -p /etc/systemd/system/user@.service.d || exit 1
    printf '[Service]\nEnvironment=SYSTEMD_UNIT_PATH=/etc/systemd/user:/run/systemd/user:/usr/lib/systemd/user\n' \
        > /etc/systemd/system/user@.service.d/koppi.conf || exit 1
fi
touch /var/lib/systemd/linger/agent || exit 1
# From the image of Ubuntu for containers: with it, what apt installs does not start.
rm -f /usr/sbin/policy-rc.d
# For the limits of services. The kernel refuses it once a process is in the cgroup of the koppi itself, where each
# `podman exec` begins. So it is done before systemd, which then finds itself where it would go.
# One can also come just now, so all move, more than once.
if cd /sys/fs/cgroup && mkdir -p init.scope; then
    for _ in $(seq 100); do
        for process in $(cat cgroup.procs); do echo "$process" > init.scope/cgroup.procs; done
        sed 's/[^ ]*/+&/g' cgroup.controllers > cgroup.subtree_control && break
        sleep 0.01
    done 2>/dev/null
fi
true
"#;

/// The image has this label when its systemd is set up for a koppi. That of a machine starts other services.
const HAS_SYSTEMD: &str = "koppi.systemd";

/// The label of the container that has the directory.
const PROJECT: &str = "koppi.project";
/// The label with the name of its directory in `~/.local/state/koppi/run`.
const OWN: &str = "koppi.own";

/// The host name in a koppi: the machine and the path in the home, such as `x-dev-shop`. A long one keeps its
/// end, with a number of the whole path, so that two of them stay two.
pub fn host_name(machine: &str, home: &str, project: &str) -> String {
    const LONGEST: usize = 63;
    let clean = |text: &str| -> String {
        let safe = |c: char| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        };
        let text: String = text.chars().map(safe).collect();
        let parts: Vec<&str> = text.split('-').filter(|part| !part.is_empty()).collect();
        parts.join("-")
    };
    let machine = clean(machine.trim().split('.').next().unwrap_or_default());
    let machine = if machine.is_empty() {
        "koppi"
    } else {
        &machine
    };
    let inside = Path::new(project).strip_prefix(home).map_or_else(
        |_| project.to_owned(),
        |below| below.to_string_lossy().into_owned(),
    );
    let path = if inside.is_empty() {
        "home".to_owned()
    } else {
        clean(&inside)
    };
    let full = format!("{machine}-{path}");
    let full = full.trim_end_matches('-');
    if full.len() <= LONGEST {
        return full.to_owned();
    }
    let short = |text: &str, size: usize| text[..text.len().min(size)].trim_matches('-').to_owned();
    let start = format!(
        "{}-{}",
        short(machine, 20),
        &crate::plan::hash(&[inside.as_bytes()])[..6]
    );
    let end = &path[path.len().saturating_sub(LONGEST - 1 - start.len())..];
    format!("{start}-{}", end.trim_matches('-'))
}

/// Ctrl-P is for the program. Podman does not take an empty list from inside a koppi.
const KEYS: &str = "--detach-keys=ctrl-^,ctrl-^,ctrl-^,ctrl-^";

/// The first process of a koppi.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum First {
    /// `koppi inside`, which holds each program for the log and has the command as its child.
    Koppi,
    /// systemd. The command comes with [`exec`].
    Systemd,
}

/// The arguments of podman up to the image. All that is not named here is not in the koppi.
#[allow(clippy::too_many_arguments)]
pub fn podman(
    first: First,
    name: &str,
    host: &str,
    project: &str,
    ids: Ids,
    tty: bool,
    env: &[String],
    mounts: &[Mount],
) -> Vec<String> {
    let mut out: Vec<String> = [
        "run",
        "--rm",
        "--pull=never",
        "--name",
        name,
        "--hostname",
        host,
        "--network=none",
        "--user=0:0",
        "--security-opt=label=disable",
        // Podman in the koppi mounts a /proc for its containers, and the kernel only lets it when this one hides
        // nothing. The koppi is no root of the host, so the files there stay closed for it.
        "--security-opt=unmask=/proc/*",
        // That of the host. The koppi has its own.
        "--unsetenv=CONTAINER_HOST",
        "--shm-size=1g",
        "--tz=local",
        "--workdir",
        project,
        "--entrypoint=",
    ]
    .map(str::to_owned)
    .to_vec();
    let more: &[&str] = match first {
        // The first process needs the capabilities to hold programs. It takes them from all others.
        First::Koppi => &["--cap-add=SYS_ADMIN,SYS_PTRACE", "--interactive", KEYS],
        // Never SYS_ADMIN: nobody would take it from the agent, and root with it can mount again, to write, what
        // is only there to read.
        First::Systemd => &["--detach", "--systemd=always"],
    };
    out.extend(more.iter().map(|&arg| arg.to_owned()));
    out.push(format!("--label={PROJECT}={project}"));
    // As `--userns=keep-id`, which sometimes failed in a koppi: the user has the same number on both
    // sides.
    for (what, id, size) in [("uid", ids.uid, ids.uids), ("gid", ids.gid, ids.gids)] {
        out.push(format!("--{what}map=0:1:{id}"));
        out.push(format!("--{what}map={id}:0:1"));
        let next = id + 1;
        out.push(format!(
            "--{what}map={next}:{next}:{}",
            size.saturating_sub(id)
        ));
    }
    if tty {
        out.push("--tty".into());
    }
    // Those of the user come without the value, because others can read a command line.
    out.extend(env.iter().map(|name| format!("--env={name}")));
    for Mount { from, to, writes } in mounts {
        let how = if *writes { "rw" } else { "ro" };
        out.push(format!("--volume={from}:{to}:{how}"));
    }
    out
}

/// The filter of podman for system calls. The one for a container without SYS_ADMIN also closes these to a namespace
/// of its own, and podman in the koppi needs them there. The kernel still asks for the capability in the namespace.
fn filter(text: &str) -> Option<String> {
    const NEEDED: [&str; 3] = ["sethostname", "setdomainname", "setns"];
    let mut profile: Value = serde_json::from_str(text).ok()?;
    let rules = profile["syscalls"].as_array_mut()?;
    for rule in rules.iter_mut() {
        let names = rule["names"].as_array_mut()?;
        names.retain(|name| !name.as_str().is_some_and(|name| NEEDED.contains(&name)));
    }
    rules.retain(|rule| {
        rule["names"]
            .as_array()
            .is_some_and(|names| !names.is_empty())
    });
    rules.push(json!({ "names": NEEDED, "action": "SCMP_ACT_ALLOW" }));
    Some(profile.to_string())
}

/// `podman exec` of the command in a koppi that runs, up to the command.
fn exec(
    container: &str,
    project: &str,
    (uid, gid): (u32, u32),
    tty: bool,
    env: &[String],
) -> Vec<String> {
    let mut out = ["exec", "--interactive", KEYS, "--workdir", project]
        .map(str::to_owned)
        .to_vec();
    out.push(format!("--user={uid}:{gid}"));
    if tty {
        out.push("--tty".into());
    }
    out.extend(env.iter().map(|name| format!("--env={name}")));
    out.push(container.to_owned());
    out
}

/// Systemd puts containers into `user.slice`, with the builds in the background, and a desktop can give that
/// slice very little of the processors. A koppi is a program that the user waits for: a virtual machine wakes
/// up thousands of times before it is open, and behind the builds that took 45 seconds and not two. So it goes to
/// the applications, with less weight than one of them. A podman of another computer has no desktop.
fn slice(is_remote: bool, runtime: Option<&Path>) -> &'static [&'static str] {
    let has_systemd = runtime.is_some_and(|dir| dir.join("systemd/private").exists());
    if is_remote || !has_systemd {
        return &[];
    }
    &["--cgroup-parent=app.slice", "--cpu-shares=205"]
}

/// The environment variables that go into a koppi. Others can be a secret or lead to something
/// outside.
pub fn is_shown(name: &str) -> bool {
    const NAMES: [&str; 11] = [
        "LANG",
        "TERM",
        "COLORTERM",
        "DISABLE_AUTOUPDATER",
        "CLAUDE_CODE_SANDBOXED",
        "AGY_CLI_FORCE_FILE_TOKEN_STORAGE",
        "CLOUD_CODE_URL",
        "AICODE_ENDPOINT_URL",
        "USER_INFO_OVERRIDE_URL",
        "WEB3_PROFILE",
        // A number, for the title of the pane.
        "PYTTY_PANE",
    ];
    NAMES.contains(&name)
        || ["LC_", "TERM_PROGRAM", "ANTHROPIC_"]
            .iter()
            .any(|start| name.starts_with(start))
}

/// The directory that Claude has for the conversations of a project.
pub fn claude_name(project: &str) -> String {
    let safe = |c: char| if c.is_ascii_alphanumeric() { c } else { '-' };
    project.chars().map(safe).collect()
}

/// What a koppi of this directory sees. A directory with settings is none, and neither is a place outside of the home.
pub fn reach_of(home: &str, project: &str) -> Result<Reach> {
    let inside = Path::new(project).strip_prefix(home).map_err(|_| {
        format!("{project} is not in the home: a koppi is for a project, ~/dev or the home")
    })?;
    let first = inside
        .components()
        .next()
        .map(|c| c.as_os_str().to_string_lossy());
    match first {
        None => Ok(Reach::Home),
        Some(name) if name.starts_with('.') => {
            Err(format!("{project} has settings, not a project"))
        }
        _ if inside == Path::new("dev") => Ok(Reach::Projects),
        _ => Ok(Reach::Project),
    }
}

/// The command for a question. The name is one word of it, and no shell reads it.
fn give(name: &str, rest: &str) -> Result<Vec<String>> {
    if name != "pass" {
        return Err(format!("nothing gives {name:?}"));
    }
    if rest.is_empty() {
        return Err("pass needs to know which one".into());
    }
    check_name(rest)?;
    Ok(["pass", "show", "--", rest].map(str::to_owned).to_vec())
}

fn check_name(name: &str) -> Result<()> {
    let safe = |c: char| c.is_alphanumeric() || "/._-@+ ".contains(c);
    if !name.chars().all(safe)
        || name
            .split('/')
            .any(|part| part == ".." || part.starts_with('-'))
    {
        return Err("only letters, numbers and / . _ - @ + are possible".into());
    }
    Ok(())
}

/// The command for a token: `github` or `github/<account>`.
pub fn lease(which: &str) -> Result<Vec<String>> {
    check_name(which)?;
    let (provider, account) = which.split_once('/').unwrap_or((which, ""));
    if provider == "github" {
        return Err(
            "a token of GitHub is for all repositories, so a koppi gets none. git works for \
                    its own one, and for others: koppi ask repo <owner>/<name>"
                .into(),
        );
    }
    if provider.is_empty() || which.contains(' ') || which.ends_with('/') {
        return Err("which token? For example google or google/<account>".into());
    }
    let words = ["tokenhub", "lease", provider, account, "--print-token"];
    let words = words.iter().filter(|word| !word.is_empty());
    Ok(words.map(|word| (*word).to_owned()).collect())
}

/// `name rest of it` as one line. Control characters could change what the user sees.
pub fn question(text: &str) -> Option<(&str, &str)> {
    let text = text.trim();
    let fine = !text.is_empty() && text.len() <= 1000 && !text.chars().any(char::is_control);
    fine.then(|| text.split_once(' ').unwrap_or((text, "")))
        .map(|(name, rest)| (name, rest.trim()))
}

// --- the koppi ---

fn home() -> Result<PathBuf> {
    std::env::home_dir().ok_or_else(|| "there is no home".into())
}

/// The questions of all koppis: only outside of them. In the home, because podman runs on the host
/// of the koppi, which has the same home and not the same /run.
fn questions() -> Result<PathBuf> {
    let dir = home()?.join(".local/state/koppi/run");
    private(&dir)?;
    Ok(dir)
}

fn private(dir: &Path) -> Result<()> {
    let made = fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir);
    made.map_err(|err| format!("{}: {err}", dir.display()))
}

/// Whether the user chose to have no koppi, with `NO_KOPPI`.
fn has_none() -> bool {
    std::env::var_os("NO_KOPPI").is_some_and(|value| !value.is_empty())
}

pub fn run(words: &[&str]) -> Result<()> {
    let (has_choice, words) = match words {
        ["--default", rest @ ..] => (true, rest),
        all => (false, all),
    };
    let (wants, words) = match words {
        ["--vm", rest @ ..] => (Some((true, false)), rest),
        ["--systemd", rest @ ..] => (Some((false, true)), rest),
        ["--podman", rest @ ..] => (Some((false, false)), rest),
        all => (None, all),
    };
    let command = match words {
        ["--", command @ ..] if !command.is_empty() => command,
        [] => &["zsh"][..],
        _ => return Err("koppi [--default] [--vm|--systemd|--podman] -- <command>".into()),
    };
    let plain = || {
        Err(format!(
            "{}: {}",
            command[0],
            Command::new(command[0]).args(&command[1..]).exec()
        ))
    };
    if Path::new(ASK).exists() {
        return if has_choice {
            plain()
        } else {
            Err("this is in a koppi already".into())
        };
    }
    if has_choice && has_none() {
        return plain();
    }
    let home = home()?;
    let project = std::env::current_dir().and_then(fs::canonicalize);
    let project = project.map_err(|err| format!("the project: {err}"))?;
    let project_text = project.to_string_lossy().into_owned();
    let reach = match reach_of(&home.to_string_lossy(), &project_text) {
        Err(why) if has_choice => {
            eprintln!("koppi: without a koppi: {why}");
            return plain();
        }
        other => other?,
    };
    let configs = configs(&home, &project_text);
    // Those of ~/dev and the home come with their first right.
    if let Some(own) = configs.last().filter(|_| reach == Reach::Project) {
        make_config(own)?;
    }
    review(&home, &configs)?;
    if reach == Reach::Project {
        review_inner(&home, &project)?;
    }
    if let Some(hint) = judge::hint(&home).filter(|_| std::io::stderr().is_terminal()) {
        eprintln!("{hint}");
    }
    let mut rights = rights_of(&home, &project_text)?;
    if let Some((vm, systemd)) = wants {
        (rights.vm, rights.systemd) = (Some(vm), Some(systemd));
    }
    if let Some(text) = reach.warning() {
        eprintln!("koppi: {text}");
    }
    let own = own_name();
    let run = questions()?.join(&own);
    // Two agents that start at the same time come to one koppi. The lock ends as this process becomes podman.
    let lock = rights.has_systemd().then(|| {
        let name = format!("lock{}", claude_name(&project_text));
        let file = fs::File::create(questions()?.join(name)).map_err(|err| err.to_string())?;
        file.lock().map_err(|err| format!("the lock: {err}"))?;
        Ok::<_, String>(file)
    });
    let _lock = lock.transpose()?;
    // The remains of a koppi with the same number.
    let _ = fs::remove_dir_all(&run);
    // After an error. When the one that answers is there, it needs the directory until it has ended the koppi.
    let clean = || {
        if !run.join(CONTROL).exists() {
            let _ = fs::remove_dir_all(&run);
        }
    };
    if rights.has_systemd() {
        if let Some(live) = find(LIVE, &project_text) {
            let done = come(&home, &project, reach, &rights, &own, &run, &live, command);
            clean();
            if done != Err(ENDS.to_owned()) {
                return done;
            }
        }
        // One that ends still has the home of the koppi.
        let end = Instant::now() + Duration::from_secs(20);
        while find(ENDING, &project_text).is_some() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let done = start(&home, &project, reach, &rights, &own, &run, command);
    clean();
    done
}

/// A koppi that takes no more agents.
const ENDS: &str = "this koppi ends";

/// A koppi with systemd that runs in the same directory.
struct Live {
    run: PathBuf,
    container: String,
}

fn find(file: &str, project: &str) -> Option<Live> {
    let dirs = fs::read_dir(questions().ok()?).ok()?.flatten();
    dirs.filter_map(|dir| {
        let text = fs::read_to_string(dir.path().join(file)).ok()?;
        let live: Value = serde_json::from_str(&text).ok()?;
        // Nobody listens on the socket of one that ended badly.
        UnixStream::connect(dir.path().join(CONTROL)).ok()?;
        (live["project"] == project).then(|| Live {
            run: dir.path(),
            container: live["container"].as_str().unwrap_or_default().to_owned(),
        })
    })
    .next()
}

/// In the directory of a koppi with systemd, when it is ready for more agents.
const LIVE: &str = "live.json";
/// The name of the same file until it is ready, and from the end of its last agent until nothing of the koppi is left.
const ENDING: &str = "ending.json";
/// What a koppi sees, to tell one that comes later when that changed.
const SHAPE: &str = "shape";

fn shape(project: &Path, reach: Reach, rights: &Rights) -> String {
    let inner = match reach {
        Reach::Project => inner(project),
        _ => Vec::new(),
    };
    let mut lines = vec![format!("{inner:?}")];
    lines.extend(rights.see.iter().map(|name| format!("see {name}")));
    lines.extend(rights.change.iter().map(|name| format!("change {name}")));
    lines.sort_unstable();
    lines.dedup();
    lines.join("\n")
}

fn machine_name() -> String {
    fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default()
}

/// Koppis can share one home and one podman, and have the same numbers of processes.
fn own_name() -> String {
    let host = machine_name();
    // It is in the path of a socket, which cannot be long.
    let host: String = host
        .trim()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(20)
        .collect();
    // A koppi can live longer than the process that made it, whose number can come again.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let seconds = now.unwrap_or_default().as_secs();
    format!("{host}-{}-{seconds}", std::process::id())
}

/// The homes of the koppis were in `box` before. A koppi of then still runs with the old path, so a link stays.
fn move_homes(home: &Path) -> Result<()> {
    let dir = home.join(".local/state/koppi");
    let (old, new) = (dir.join("box"), dir.join("homes"));
    if old.is_symlink() || !old.is_dir() || new.exists() {
        return Ok(());
    }
    fs::rename(&old, &new)
        .and_then(|()| std::os::unix::fs::symlink("homes", &old))
        .map_err(|err| format!("{}: {err}", old.display()))
}

/// The environment of an agent in its koppi. Its login of Claude goes to `login`, below its own name.
fn environment(
    home: &Path,
    project: &Path,
    reach: Reach,
    uid: u32,
    own: &str,
    login: &Path,
) -> Result<Vec<String>> {
    let mut env: Vec<String> = std::env::vars_os()
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .filter(|name| is_shown(name))
        .collect();
    // Only for the koppi: podman itself needs its own HOME and PATH. None of these is a secret.
    let mut set = |name: &str, value: &str| env.push(format!("{name}={value}"));
    // The login that tokenhub made for this session.
    if let Some(dir) = std::env::var_os("CLAUDE_SECURESTORAGE_CONFIG_DIR") {
        let from = Path::new(&dir).join(".credentials.json");
        let own_login = login.join(own);
        private(&own_login)?;
        if from.exists() {
            fs::copy(&from, own_login.join(".credentials.json"))
                .map_err(|err| format!("the login: {err}"))?;
        }
        set("CLAUDE_SECURESTORAGE_CONFIG_DIR", &format!("{LOGIN}/{own}"));
    }
    // The settings of git in the home are not there.
    for (key, names) in [
        ("user.name", ["GIT_AUTHOR_NAME", "GIT_COMMITTER_NAME"]),
        ("user.email", ["GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL"]),
    ] {
        if let Ok(out) = Command::new("git").args(["config", key]).output()
            && let Ok(value) = String::from_utf8(out.stdout)
            && !value.trim().is_empty()
        {
            for name in names {
                set(name, value.trim());
            }
        }
    }
    // A koppi has neither SSH nor a login: `git` outside looks at the repository and adds it.
    let gateway = format!("url.http://127.0.0.1:{}/.insteadOf", git::PORT);
    let addresses = [
        "https://github.com/",
        "git@github.com:",
        "ssh://git@github.com/",
    ];
    set("GIT_CONFIG_COUNT", &addresses.len().to_string());
    for (index, address) in addresses.iter().enumerate() {
        set(&format!("GIT_CONFIG_KEY_{index}"), &gateway);
        set(&format!("GIT_CONFIG_VALUE_{index}"), address);
    }
    let proxy = format!("http://127.0.0.1:{}", net::PROXY);
    for name in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
        set(name, &proxy);
    }
    for name in ["NO_PROXY", "no_proxy"] {
        set(name, "127.0.0.1,localhost");
    }
    for (name, value) in [
        ("HOME", home.to_string_lossy().trim_end_matches('/')),
        ("USER", "agent"),
        ("LOGNAME", "agent"),
        ("SHELL", "/usr/bin/zsh"),
        ("XDG_RUNTIME_DIR", &format!("/run/user/{}", uid)),
    ] {
        set(name, value);
    }
    set(
        "PATH",
        &format!("{TOOLS}:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"),
    );
    // Not needed, and with a closed web it would ask closed addresses all the time.
    set("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
    // With the whole home, the login of Codex stays where tokenhub made it.
    if reach == Reach::Home
        && let Some(dir) =
            std::env::var_os("CODEX_HOME").filter(|dir| Path::new(dir).starts_with(home))
    {
        set("CODEX_HOME", &dir.to_string_lossy());
    }
    let short = project.file_name().unwrap_or_default().to_string_lossy();
    set("KOPPI", &short);
    set(AGENT, own);
    set(
        "KOPPI_TMP",
        &shared_tmp(home, &project.to_string_lossy()).to_string_lossy(),
    );

    Ok(env)
}

/// What tyttyy looks for, see `show_session`.
fn make_view(home: &Path, run: &Path) -> Result<()> {
    let view = run.join("claude");
    private(&view.join("sessions"))?;
    std::os::unix::fs::symlink(home.join(".claude/projects"), view.join("projects"))
        .map_err(|err| format!("{}: {err}", view.display()))
}

/// Podman in the place of the agent: with its name, so that a terminal knows it. Podman does not use these.
fn as_agent(run: &Path, command: &[&str]) -> Command {
    let mut podman = Command::new("podman");
    podman
        .arg0(command[0])
        .env("CLAUDE_CONFIG_DIR", run.join("claude"))
        .env("TYTTYY_CONTROL", run.join(CONTROL));
    podman
}

/// This process becomes the agent in a koppi with systemd. Only an error comes back.
fn go_in(
    mut podman: Command,
    container: &str,
    project: &Path,
    env: &[String],
    ids: (u32, u32),
    command: &[&str],
) -> Result<()> {
    let tty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    podman
        .args(exec(container, &project.to_string_lossy(), ids, tty, env))
        .args(["/run/koppi/bin/koppi", "enter", &model_ports()])
        .args(command);
    Err(format!("podman: {}", podman.exec()))
}

/// Brings this agent to the koppi that is `live`.
///
/// Nothing here goes to the home of the koppi, the project or the logins before the koppi took it, and then only with a
/// rename: the agents there can put a link into the place of each directory at any time.
#[allow(clippy::too_many_arguments)]
fn come(
    home: &Path,
    project: &Path,
    reach: Reach,
    rights: &Rights,
    own: &str,
    run: &Path,
    live: &Live,
    command: &[&str],
) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    private(run)?;
    make_view(home, run)?;
    let login = run.join("login");
    private(&login)?;
    let user = fs::metadata(run).map_err(|err| err.to_string())?;
    let ids = (user.uid(), user.gid());
    let env = environment(home, project, reach, ids.0, own, &login)?;
    let model = model_ports();
    join(live, own, command, &model)?;
    if login.join(own).exists() {
        fs::rename(login.join(own), live.run.join("login").join(own))
            .map_err(|err| format!("the login: {err}"))?;
    }
    if fs::read_to_string(live.run.join(SHAPE)).ok() != Some(shape(project, reach, rights)) {
        eprintln!(
            "koppi: the other projects of this koppi changed since it started: they count when all agents of it ended"
        );
    }
    if !model.is_empty() {
        let user = format!("--user={}:{}", ids.0, ids.1);
        let ports = ["/run/koppi/bin/koppi", "ports", "--more", &model];
        quiet(
            Command::new("podman")
                .args(["exec", "--detach", &user, &live.container])
                .args(ports),
        )?;
    }
    eprintln!("koppi: in the koppi that runs here already");
    go_in(
        as_agent(run, command),
        &live.container,
        project,
        &env,
        ids,
        command,
    )
}

/// Starts a koppi with this agent.
fn start(
    home: &Path,
    project: &Path,
    reach: Reach,
    rights: &Rights,
    own: &str,
    run: &Path,
    command: &[&str],
) -> Result<()> {
    let project_text = project.to_string_lossy().into_owned();
    let name = claude_name(&project_text);
    move_homes(home)?;
    let state = home.join(".local/state/koppi/homes").join(&name);
    let conversations = home.join(".claude/projects").join(&name);
    let logs = home.join(".local/state/koppi/log").join(&name);
    for dir in [state.as_path(), &conversations, &logs, run] {
        private(dir)?;
    }
    // Two koppis can start at the same time. The lock ends with this process, or as it becomes podman.
    let lock = questions()?.join("lock");
    let lock = fs::File::create(&lock).map_err(|err| format!("{}: {err}", lock.display()))?;
    lock.lock().map_err(|err| format!("the lock: {err}"))?;
    if reach != Reach::Home {
        // A koppi before this one could have left links in its home, and what is written there now would go through them.
        for path in [
            ".claude",
            ".codex",
            ".gemini/config",
            &format!("{AGY}/conversations"),
            &format!("{AGY}/brain"),
        ] {
            drop_links(&state, Path::new(path))?;
        }
        seed_claude(home, &state, &project_text)?;
        seed_codex(home, &state, &project_text)?;
        seed_agy(home, &state, &project_text)?;
    }
    let socket = run.join("ask");
    let listener = UnixListener::bind(&socket).map_err(|err| format!("the socket: {err}"))?;
    let program = std::env::current_exe().map_err(|err| err.to_string())?;
    let tools = run.join("bin");
    private(&tools)?;
    let failed = |err: std::io::Error| format!("{}: {err}", tools.display());
    fs::copy(&program, tools.join("koppi")).map_err(failed)?;
    for (name, text) in [
        ("pass", PASS),
        ("tokenhub", TOKENHUB),
        ("mailbox", BROKER),
        ("web3", BROKER),
        ("wl-paste", WL_PASTE),
        ("wl-copy", WL_COPY),
        ("agentleman", AGENTLEMAN),
    ] {
        let file = tools.join(name);
        fs::write(&file, text)
            .and_then(|()| fs::set_permissions(&file, fs::Permissions::from_mode(0o755)))
            .map_err(failed)?;
    }

    // The command lines of MCP servers. None takes the place of one of the image or of koppi: those of koppi are first.
    for file in fs::read_dir(home.join(CLIENTS))
        .into_iter()
        .flatten()
        .flatten()
    {
        let to = tools.join(file.file_name());
        if !to.exists() && file.metadata().is_ok_and(|data| data.is_file()) {
            fs::copy(file.path(), to).map_err(failed)?;
        }
    }

    // Below those of Codex, so that osmosis has them too. Codex outside only looks in directories of a year.
    let talks = home.join(".codex/sessions/koppi").join(&name);
    if reach != Reach::Home {
        private(&talks)?;
        bring_talk(home, &state, &talks, &project_text, command);
    }
    let login = run.join("login");
    private(&login)?;
    let codex_home = std::env::var_os("CODEX_HOME").map(PathBuf::from);
    let has_agy = std::env::var_os("AGY_CLI_FORCE_FILE_TOKEN_STORAGE").is_some();
    copy_logins(home, run, codex_home.as_deref(), has_agy);

    let sessions = run.join("sessions");
    private(&sessions)?;
    make_view(home, run)?;

    let own_home = |path: &str| {
        home.join(path)
            .to_string_lossy()
            .trim_end_matches('/')
            .to_owned()
    };
    let mut mounts = vec![
        Mount::new(&login, LOGIN, true),
        Mount::new(&tools, TOOLS, false),
        Mount::new(&socket, ASK, true),
    ];
    // Two koppis of one project have the same numbers of processes.
    let processes = Mount::new(&sessions, &own_home(".claude/sessions"), true);
    if reach == Reach::Home {
        mounts.extend(whole_home(home, &state, run)?);
        private(&home.join(".claude/sessions"))?;
        mounts.push(processes);
    } else {
        mounts.extend([
            Mount::new(&state, &own_home(""), true),
            Mount::new(
                &conversations,
                &own_home(&format!(".claude/projects/{name}")),
                true,
            ),
            Mount::new(&talks, &own_home(".codex/sessions"), true),
            processes,
            Mount::new(project, &project_text, true),
        ]);
        mounts.extend(rules(home));
    }
    match reach {
        Reach::Project => {
            mounts.extend(guard_git(home, project)?);
            mounts.extend(guard_config(home, project)?);
            mounts.extend(guard_inner(project)?);
            // The project is there already, and podman takes no place twice.
            let is_new = |mount: &Mount| Path::new(&mount.to) != project;
            mounts.extend(skills(home).into_iter().filter(is_new));
            mounts.extend(others(home, project, rights)?);
        }
        // All of it is there. What the user said yes to is not in ~/dev.
        Reach::Projects => {
            let file = project.join(CONFIG);
            if read_config(&file)?.is_some() {
                mounts.push(Mount::new(&file, &file.to_string_lossy(), false));
            }
        }
        Reach::Home => {}
    }

    // Never less than what the rights say: without KVM there is no koppi.
    let machine = is_machine(rights).then(machine).transpose()?;
    if let Some(machine) = &machine {
        mounts.push(Mount::new(&machine.dir, MACHINE, false));
    }

    let first = if rights.has_systemd() {
        First::Systemd
    } else {
        First::Koppi
    };
    let runtime = match (&machine, first) {
        (Some(_), _) => "vm",
        (None, First::Systemd) => "systemd",
        (None, First::Koppi) => "podman",
    };

    let ids = ids(run)?;
    let shared = shared_tmp(home, &project_text);
    let is_remote = std::env::var_os("CONTAINER_HOST").is_some();
    let source = make_shared(home, &shared, ids.uid, is_remote)?;
    mounts.push(Mount::new(&source, &shared.to_string_lossy(), true));
    if reach != Reach::Home {
        make_places(home, &state, &mounts)?;
    }
    let env = environment(home, project, reach, ids.uid, own, &login)?;
    let mut podman_command = as_agent(run, command);
    let tty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let model = model_ports();
    let image = image()?;
    if first == First::Systemd {
        let format = format!("--format={{{{index .Labels \"{HAS_SYSTEMD}\"}}}}");
        let out = Command::new("podman")
            .args(["image", "inspect", &format, &image])
            .output()
            .map_err(|err| format!("podman: {err}"))?;
        if String::from_utf8_lossy(&out.stdout).trim() != "1" {
            return Err("the image is too old for systemd = true: koppi image build".into());
        }
    }
    let calls = match first {
        First::Koppi => None,
        First::Systemd => {
            let of_podman = fs::read_to_string("/usr/share/containers/seccomp.json");
            let file = run.join("seccomp.json");
            match of_podman.ok().and_then(|text| filter(&text)) {
                Some(text) => {
                    fs::write(&file, text).map_err(|err| format!("{}: {err}", file.display()))?;
                    Some(file)
                }
                None => {
                    eprintln!(
                        "koppi: podman in this koppi will not work: there is no /usr/share/containers/seccomp.json"
                    );
                    None
                }
            }
        }
    };

    let host = host_name(&machine_name(), &home.to_string_lossy(), &project_text);
    let container = format!("koppi-{host}-{}", std::process::id());
    if first == First::Systemd {
        // When this start breaks off, the next one waits until nothing is left of it.
        let live = json!({ "project": project_text, "container": container });
        fs::write(run.join(ENDING), live.to_string()).map_err(|err| err.to_string())?;
    }

    // The one that answers stays outside. This process becomes podman, so that signals, the
    // terminal and the exit code are those of the command.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let log = logs.join(format!("{}-{own}.jsonl", now.unwrap_or_default().as_secs()));
    // An error in it shows here, and not in the one that answers.
    Log::new(&log, Stops::default(), Box::new(|| {}))?.event(
        "start",
        json!({
            "project": project_text, "koppi": own, "command": command,
            "runtime": runtime, "exec_log": first == First::Koppi,
        }),
    );
    Command::new(&program)
        .args([
            "answers",
            &std::process::id().to_string(),
            &project_text,
            &model,
            own,
            &log.to_string_lossy(),
            &container,
            runtime,
        ])
        // For agentleman: what this koppi is to it.
        .env("AGENTLEMAN_KOPPI_PID", std::process::id().to_string())
        .env("AGENTLEMAN_KOPPI_ARGS", json!(command).to_string())
        // The names that an older agentleman reads.
        .env("AGENTLEMAN_BOX_PID", std::process::id().to_string())
        .env("AGENTLEMAN_BOX_ARGS", json!(command).to_string())
        .stdin(Stdio::from(std::os::fd::OwnedFd::from(listener)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|err| format!("the answers: {err}"))?;
    // What is the agent's comes with it, and not to systemd.
    let (own_tty, own_env) = match first {
        First::Koppi => (tty, env.as_slice()),
        First::Systemd => (false, &[][..]),
    };
    let mut container_command = Command::new("podman");
    let create = match first {
        First::Koppi => &mut podman_command,
        First::Systemd => &mut container_command,
    };
    create
        .args(podman(
            first,
            &container,
            &host,
            &project_text,
            ids,
            own_tty,
            own_env,
            &mounts,
        ))
        .args(slice(
            std::env::var_os("CONTAINER_HOST").is_some(),
            std::env::var_os("XDG_RUNTIME_DIR")
                .as_deref()
                .map(Path::new),
        ))
        .arg(format!("--label={OWN}={own}"))
        .args(calls.map(|file| format!("--security-opt=seccomp={}", file.display())))
        .args(machine.as_ref().map(|_| "--device=/dev/kvm"))
        .arg(&image)
        .args(machine.iter().flat_map(Machine::command));
    if first == First::Systemd {
        create
            .args(["/run/koppi/bin/koppi", "boot", &ids.uid.to_string()])
            .arg(home)
            .args([&project_text, &model]);
        // Without the one that answers, nobody would end the container.
        let end = Instant::now() + Duration::from_secs(5);
        while UnixStream::connect(run.join(CONTROL)).is_err() {
            if Instant::now() > end {
                return Err("the one that answers did not start".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        quiet(create)?;
        // The container has its places. The start of systemd is not to stop other koppis.
        drop(lock);
        wait_until_ready(&container, ids.uid)?;
        fs::write(run.join(SHAPE), shape(project, reach, rights))
            .and_then(|()| fs::rename(run.join(ENDING), run.join(LIVE)))
            .map_err(|err| format!("{}: {err}", run.display()))?;
        eprintln!("koppi: with systemd, and without a log of each program");
        return go_in(
            podman_command,
            &container,
            project,
            &env,
            (ids.uid, ids.gid),
            command,
        );
    }
    podman_command
        .args(["/run/koppi/bin/koppi", "inside"])
        .args([&ids.uid.to_string(), &ids.gid.to_string()])
        .arg(home)
        .arg(&project_text)
        .arg(&model)
        .args(command);
    Err(format!("podman: {}", podman_command.exec()))
}

/// Asks the one that answers for `live` to take this agent too.
fn join(live: &Live, own: &str, command: &[&str], model: &str) -> Result<()> {
    let codex = std::env::var_os("CODEX_HOME").map(PathBuf::from);
    let has_agy = std::env::var_os("AGY_CLI_FORCE_FILE_TOKEN_STORAGE").is_some();
    let request = json!({
        "do": "join", "agent": own, "pid": std::process::id(), "command": command, "model": model,
        "codex": codex, "agy": has_agy,
    });
    let ask = || -> std::io::Result<String> {
        let mut stream = UnixStream::connect(live.run.join(CONTROL))?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        stream.write_all(format!("{request}\n").as_bytes())?;
        let mut answer = String::new();
        BufReader::new(stream).read_line(&mut answer)?;
        Ok(answer)
    };
    let answer: Value = serde_json::from_str(&ask().unwrap_or_default()).unwrap_or_default();
    match answer["error"].as_str() {
        _ if answer["done"] == true => Ok(()),
        Some(why) if why != ENDS => Err(format!("the koppi that runs here: {why}")),
        _ => Err(ENDS.into()),
    }
}

/// Runs podman without showing anything. Its error has what it said.
fn quiet(command: &mut Command) -> Result<()> {
    let out = command
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("podman: {err}"))?;
    let said = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    out.status.success().then_some(()).ok_or(said)
}

/// Waits until systemd and the ports of a new koppi are there for the agent.
fn wait_until_ready(container: &str, uid: u32) -> Result<()> {
    let ready = ["exec", "--user=0:0", container, "/run/koppi/bin/koppi"];
    let mut command = Command::new("podman");
    quiet(command.args(ready).args(["ready", &uid.to_string()])).map_err(|why| {
        // Only while it is there, and mostly what the first process said before it ended.
        let logs = Command::new("podman").args(["logs", container]).output();
        let logs = logs.map(|out| String::from_utf8_lossy(&out.stderr).trim().to_owned());
        format!("systemd did not start: {why} {}", logs.unwrap_or_default())
    })
}

/// The rules and skills of the agents have no secrets.
fn rules(home: &Path) -> Vec<Mount> {
    [
        ".zshrc",
        ".claude/CLAUDE.md",
        ".claude/settings.json",
        ".claude/skills",
        ".claude/agents",
        ".codex/AGENTS.md",
        ".codex/hooks.json",
        ".codex/skills",
        ".gemini/config/skills",
        ".gemini/config/hooks.json",
    ]
    .iter()
    .filter_map(|path| {
        let place = home.join(path);
        // Podman mounts the target of a link.
        let real = fs::canonicalize(&place).ok()?;
        Some(Mount::new(&real, &place.to_string_lossy(), false))
    })
    .collect()
}

/// The other projects that the rights name.
fn others(home: &Path, project: &Path, rights: &Rights) -> Result<Vec<Mount>> {
    let dev = home.join("dev");
    let mut mounts = Vec::new();
    let mut names: Vec<(&str, bool)> = Vec::new();
    names.extend(rights.see.iter().map(|name| (name.as_str(), false)));
    names.extend(rights.change.iter().map(|name| (name.as_str(), true)));
    if !names.iter().any(|(name, _)| *name == "agents") {
        names.push(("agents", false));
    }
    for (name, writes) in names {
        let (path, to) = (dev.join(name), format!("{}/{name}", dev.display()));
        // What is in the project is there already, to write.
        if path.starts_with(project) {
            continue;
        }
        // A link could lead to a place that the rights do not name.
        match fs::canonicalize(&path) {
            Ok(real) if real == path => mounts.push(Mount::new(&path, &to, writes)),
            Ok(_) => return Err(format!("{CONFIG}: {name} is a link")),
            Err(_) => {
                if name != "agents" {
                    eprintln!("koppi: {name} is not on this computer");
                }
                continue;
            }
        }
        if writes {
            mounts.extend(guard_git(home, &path)?);
            make_config(&path.join(CONFIG))?;
            mounts.extend(guard_config(home, &path)?);
        }
    }
    Ok(mounts)
}

/// The whole home, but not what decides over koppis: the answers of the user, the log and the sockets are not there,
/// and neither are the terminals of tyttyy, where a program could type `koppi allow`. The settings can be read.
fn whole_home(home: &Path, state: &Path, run: &Path) -> Result<Vec<Mount>> {
    let nothing = run.join("nothing");
    let programs = run.join("programs");
    // The podman of the koppi must not share the store of the one outside.
    let store = state.join(".local/share/containers");
    for dir in [&nothing, &programs, &store] {
        private(dir)?;
    }
    // For `START`: a virtual machine does not show what is a mount.
    fs::write(programs.join(".koppi"), "")
        .map_err(|err| format!("{}: {err}", programs.display()))?;
    let mut closed = vec![
        home.join(".local/state/koppi"),
        home.join(".local/state/tyttyy"),
    ];
    if let Some(dir) = std::env::var_os("TYTTYY_STATE_DIR").map(PathBuf::from)
        && dir.starts_with(home)
        && !closed.contains(&dir)
    {
        closed.push(dir);
    }
    let mut places: Vec<(PathBuf, Mount)> = Vec::new();
    let mut put = |path: PathBuf, from: &Path, writes: bool| {
        let mount = Mount::new(from, &path.to_string_lossy(), writes);
        places.push((path, mount));
    };
    for dir in &closed {
        // Also when it is not there yet: tyttyy could make it later.
        private(dir)?;
        put(dir.clone(), &nothing, false);
    }
    for (name, from) in [
        (".local/bin", &programs),
        (".local/share/containers", &store),
    ] {
        let dir = home.join(name);
        private(&dir)?;
        put(dir, from, true);
    }
    for name in [".config/koppi", ".local/share/koppi", ".local/share/mcpd"] {
        let dir = home.join(name);
        if dir.exists() {
            put(dir.clone(), &dir, false);
        }
    }
    let table = fs::read_to_string("/proc/net/unix").unwrap_or_default();
    for socket in sockets(&table, home) {
        if !closed.iter().any(|dir| socket.starts_with(dir)) && socket.exists() {
            put(socket, Path::new("/dev/null"), false);
        }
    }
    held(home, places)
}

/// The sockets below `home` that take connections: each one is a program outside.
fn sockets(table: &str, home: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = table
        .lines()
        .filter_map(|line| {
            let mut words = line.split_ascii_whitespace();
            // `SO_ACCEPTCON`
            let listens = words.nth(3)? == "00010000";
            let path = &line[line.find(" /")? + 1..];
            (listens && Path::new(path).starts_with(home)).then(|| PathBuf::from(path))
        })
        .collect();
    all.sort_unstable();
    all.dedup();
    all
}

/// `places` in the home, and the home itself. A directory that has a mount in it can still be renamed, and another one could
/// take its place, which is the one that koppi outside would read. The directory of a mount itself cannot. So each
/// directory on the way is a mount too.
fn held(home: &Path, places: Vec<(PathBuf, Mount)>) -> Result<Vec<Mount>> {
    let mut all = vec![Mount::new(home, &home.to_string_lossy(), true)];
    for (path, mount) in places {
        let parent = path.parent().unwrap_or(home);
        // Podman would follow a link, and the koppi could change it.
        if fs::canonicalize(&path).ok().as_deref() != Some(&path) {
            return Err(format!(
                "{} is behind a link: a koppi with the whole home could change it",
                path.display()
            ));
        }
        let mut on_the_way: Vec<&Path> = parent
            .ancestors()
            .take_while(|dir| dir.starts_with(home) && *dir != home)
            .collect();
        on_the_way.reverse();
        for dir in on_the_way {
            let way = Mount::new(dir, &dir.to_string_lossy(), true);
            if !all.iter().any(|each| each.to == way.to) {
                all.push(way);
            }
        }
        all.push(mount);
    }
    Ok(all)
}

fn is_machine(rights: &Rights) -> bool {
    rights.vm == Some(true)
}

/// Where the koppi has the files of [`Machine`].
const MACHINE: &str = "/run/koppi/vm";

/// A koppi in a virtual machine of its own, in the container: a hole in the kernel of the machine
/// leads only to the container.
struct Machine {
    /// `koppi-vm`, its libraries and the kernel, from vm/build.sh.
    dir: PathBuf,
    cpus: usize,
    /// In MiB. What the machine does not use, the host has.
    memory: u64,
}

fn machine() -> Result<Machine> {
    let dir = home()?.join(".local/share/koppi/vm");
    if !dir.join("koppi-vm").exists() {
        return Err(format!(
            "there is no {}: run vm/build.sh of koppi",
            dir.display()
        ));
    }
    let out = Command::new("podman")
        .args(["info", "--format", "{{.Host.CPUs}} {{.Host.MemTotal}}"])
        .output()
        .map_err(|err| format!("podman: {err}"))?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut numbers = text.split_whitespace().map(str::parse::<u64>);
    let (Some(Ok(cpus)), Some(Ok(memory))) = (numbers.next(), numbers.next()) else {
        return Err("podman does not say how large the host is".into());
    };
    Ok(Machine {
        dir,
        cpus: cpus.clamp(1, 16) as usize,
        memory: (memory >> 21).max(1024),
    })
}

impl Machine {
    fn command(&self) -> [String; 4] {
        [
            format!("{MACHINE}/koppi-vm"),
            self.cpus.to_string(),
            self.memory.to_string(),
            ASK.to_owned(),
        ]
    }
}

fn ids(own: &Path) -> Result<Ids> {
    use std::os::unix::fs::MetadataExt;
    let own = fs::metadata(own).map_err(|err| err.to_string())?;
    let format = "{{range .Host.IDMappings.UIDMap}}{{.Size}} {{end}}/{{range .Host.IDMappings.GIDMap}}{{.Size}} {{end}}";
    let out = Command::new("podman")
        .args(["info", "--format", format])
        .output()
        .map_err(|err| format!("podman: {err}"))?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    // The first one is the user itself.
    let sum = |text: &str| {
        text.split_whitespace()
            .skip(1)
            .flat_map(str::parse::<u32>)
            .sum()
    };
    let (uids, gids) = text
        .split_once('/')
        .ok_or("podman does not say its numbers of users")?;
    let ids = Ids {
        uid: own.uid(),
        gid: own.gid(),
        uids: sum(uids),
        gids: sum(gids),
    };
    if ids.uids <= ids.uid || ids.gids <= ids.gid {
        return Err("podman has too few numbers for users: see /etc/subuid".into());
    }
    Ok(ids)
}

/// The one of `koppi image build`. Without it that of this machine, or the newest recipe of a machine.
fn image() -> Result<String> {
    let host = machine_name();
    let of = |what: &[&str]| {
        let out = Command::new("podman").args(what).output().ok()?;
        let text = String::from_utf8(out.stdout).ok()?.trim().to_owned();
        (out.status.success() && !text.is_empty()).then_some(text)
    };
    let name = crate::plan::container(host.trim());
    let arch = crate::plan::arch(std::env::consts::ARCH).unwrap_or("amd64");
    let id = |image: &str| of(&["image", "inspect", "--format={{.Id}}", image]);
    id(&crate::plan::agent_image(arch))
        .or_else(|| of(&["container", "inspect", "--format={{.Image}}", &name]))
        .or_else(|| id(&crate::plan::newest_image(arch)))
        .ok_or_else(|| "there is no image on this computer: koppi image build".into())
}

/// The settings and hooks of a repository name programs, and git runs them outside of the koppi too:
/// for the user, for `osmosis` and for `git-home`. So the koppi cannot change them. A mount of `.git`
/// itself keeps it from being replaced as a whole.
fn guard_git(home: &Path, project: &Path) -> Result<Vec<Mount>> {
    let git = project.join(".git");
    if !git.exists() {
        let made = Command::new("git")
            .args(["init", "-q"])
            .arg(project)
            .status();
        if !made.is_ok_and(|status| status.success()) {
            return Err("git init failed".into());
        }
    }
    if git.is_file() {
        let mut all = vec![Mount::new(&git, &git.to_string_lossy(), false)];
        if let Some(main) = main_git(home, project, &git) {
            all.extend(guard(&main)?);
        }
        return Ok(all);
    }
    guard(&git)
}

/// The repository of a linked worktree. It has to know the worktree too: the file alone could name any directory.
fn main_git(home: &Path, project: &Path, git: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(git).ok()?;
    let own = fs::canonicalize(text.trim().strip_prefix("gitdir: ")?).ok()?;
    let main = own.parent()?.parent()?;
    let back = fs::read_to_string(own.join("gitdir")).ok()?;
    let fine = own.parent()?.ends_with(".git/worktrees")
        && main.starts_with(home)
        && !main.starts_with(project)
        && fs::canonicalize(back.trim()).ok()? == fs::canonicalize(git).ok()?;
    fine.then(|| main.to_owned())
}

fn guard(git: &Path) -> Result<Vec<Mount>> {
    let hooks = git.join("hooks");
    fs::create_dir_all(&hooks).map_err(|err| format!("{}: {err}", hooks.display()))?;
    let mut all = vec![
        Mount::new(git, &git.to_string_lossy(), true),
        Mount::new(&hooks, &hooks.to_string_lossy(), false),
    ];
    for name in ["config", "config.worktree"] {
        let file = git.join(name);
        if !file.exists() {
            fs::write(&file, "").map_err(|err| format!("{}: {err}", file.display()))?;
        }
        all.push(Mount::new(&file, &file.to_string_lossy(), false));
    }
    Ok(all)
}

/// How deep the projects of a directory such as `~/dev/company` can be.
const DEEPEST: usize = 3;

/// The projects in a directory that has only projects, such as `~/dev/company`: its own repository has no remote.
/// Those behind a link are not there, and neither is a project in a project.
fn inner(dir: &Path) -> Vec<PathBuf> {
    let git = dir.join(".git");
    let has_remote = |text: String| text.contains("[remote");
    if git.is_file() || fs::read_to_string(git.join("config")).is_ok_and(has_remote) {
        return Vec::new();
    }
    let mut out = Vec::new();
    look_for_projects(dir, DEEPEST, &mut out);
    out.sort_unstable();
    out
}

fn look_for_projects(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let is_other = name.to_string_lossy().starts_with('.')
            || ["node_modules", "target"].iter().any(|each| name == *each);
        // Of the entry itself: a link is no directory here.
        if is_other || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let path = entry.path();
        if fs::symlink_metadata(path.join(".git")).is_ok() {
            out.push(path);
        } else if depth > 1 {
            look_for_projects(&path, depth - 1, out);
        }
    }
}

/// What [`guard_git`] does, for the projects in the directory. A koppi could have made them, so nothing here may
/// be a link: a mount would lead to its target.
fn guard_inner(project: &Path) -> Result<Vec<Mount>> {
    let mut all: Vec<Mount> = Vec::new();
    for dir in inner(project) {
        let git = dir.join(".git");
        let is_link = |path: &Path| path.is_symlink();
        let is_strange = is_link(&git)
            || ["hooks", "config", "config.worktree"]
                .iter()
                .any(|name| is_link(&git.join(name)));
        if is_strange {
            return Err(format!(
                "{} has a link in the place of its settings: look at it first",
                git.display()
            ));
        }
        // Each directory on the way is a mount, as in `held`: else it could be renamed, with another one in its place.
        let mut way: Vec<&Path> = dir
            .ancestors()
            .take_while(|each| *each != project)
            .collect();
        way.reverse();
        for each in way {
            let mount = Mount::new(each, &each.to_string_lossy(), true);
            if !all.iter().any(|other| other.to == mount.to) {
                all.push(mount);
            }
        }
        if git.is_dir() {
            all.extend(guard(&git)?);
        } else {
            all.push(Mount::new(&git, &git.to_string_lossy(), false));
        }
        let config = dir.join(CONFIG);
        if !is_link(&config) && config.is_file() {
            all.push(Mount::new(&config, &config.to_string_lossy(), false));
        }
    }
    Ok(all)
}

/// The koppi can only read the `koppi.toml` of a project, and git does not show one that koppi made.
fn guard_config(home: &Path, project: &Path) -> Result<Option<Mount>> {
    let file = project.join(CONFIG);
    if below_dev(home, &project.to_string_lossy()).is_none() {
        return Ok(None);
    }
    let info = project.join(".git/info");
    // The koppi can write there: a link could lead to another file.
    if fs::canonicalize(&info).is_ok_and(|real| real == info) {
        let exclude = info.join("exclude");
        let line = format!("/{CONFIG}");
        let old = read_config(&exclude)?.unwrap_or_default();
        if !old.lines().any(|each| each == line) {
            let gap = if old.is_empty() || old.ends_with('\n') {
                ""
            } else {
                "\n"
            };
            write_config(&exclude, &format!("{old}{gap}{line}\n"))?;
        }
    }
    Ok(Some(Mount::new(&file, &file.to_string_lossy(), false)))
}

/// The ports of the model on this computer, such as `4001,4002`: `tokenhub run` adds the login there. The koppi gets
/// ports with the same numbers.
fn model_ports() -> String {
    let names = [
        "ANTHROPIC_BASE_URL",
        "CLOUD_CODE_URL",
        "AICODE_ENDPOINT_URL",
        "USER_INFO_OVERRIDE_URL",
    ];
    let mut ports: Vec<u16> = names
        .iter()
        .filter_map(|name| local_port(&std::env::var(name).ok()?))
        .collect();
    ports.sort_unstable();
    ports.dedup();
    let ports: Vec<String> = ports.iter().map(u16::to_string).collect();
    ports.join(",")
}

fn local_port(url: &str) -> Option<u16> {
    let rest = url.strip_prefix("http://127.0.0.1:")?;
    rest.split('/').next()?.parse().ok()
}

fn numbers(ports: &str) -> Vec<u16> {
    ports
        .split(',')
        .filter_map(|port| port.parse().ok())
        .collect()
}

/// Where a koppi has the logins that tokenhub made for this session. They work for some hours and cannot make new ones.
const LOGIN: &str = "/run/koppi/login";

/// Codex and agy have their login in a file, and tokenhub writes a new one there before it ends.
fn copy_logins(home: &Path, run: &Path, codex: Option<&Path>, has_agy: bool) {
    let codex = codex.map(|dir| dir.join("auth.json"));
    let agy = has_agy.then(|| home.join(".gemini/antigravity-cli/antigravity-oauth-token"));
    for (from, name) in [(codex, "codex"), (agy, "agy")] {
        let Some(new) = from.and_then(|from| fs::read(from).ok()) else {
            continue;
        };
        let to = run.join("login").join(name);
        // Never through a link, and never a pipe that nobody writes to.
        if read_file(&to.to_string_lossy()).is_ok_and(|old| old == new) {
            continue;
        }
        let next = to.with_extension("new");
        // The koppi could put a link there.
        let _ = fs::remove_file(&next);
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&next);
        let _ = file
            .and_then(|mut file| file.write_all(&new))
            .and_then(|()| fs::rename(&next, &to));
    }
}

fn link(to: &str, at: &Path) -> Result<()> {
    if fs::read_link(at).is_ok_and(|old| old == Path::new(to)) {
        return Ok(());
    }
    let _ = fs::remove_file(at);
    std::os::unix::fs::symlink(to, at).map_err(|err| format!("{}: {err}", at.display()))
}

/// The settings of Codex name other projects: only the first lines, which are for all, go in.
fn seed_codex(home: &Path, state: &Path, project: &str) -> Result<()> {
    let dir = state.join(".codex");
    private(&dir)?;
    link(&format!("{LOGIN}/codex"), &dir.join("auth.json"))?;
    let to = dir.join("config.toml");
    let own = fs::read_to_string(home.join(".codex/config.toml")).unwrap_or_default();
    replace(&to, &codex_settings(&own, &home.to_string_lossy(), project))
}

fn codex_settings(own: &str, home: &str, project: &str) -> String {
    let hooks = format!("[hooks.state.\"{home}/.codex/hooks.json:");
    let mut section = "";
    let mut out = Vec::new();
    for line in own.lines() {
        if line.starts_with('[') {
            section = line;
        }
        let key = line.split('=').next().unwrap_or_default().trim();
        let goes = match section {
            "" => ["model", "model_reasoning_effort"].contains(&key),
            "[tui]" | "[features]" | "[hooks.state]" => true,
            // Or it asks whether the hooks of the user are fine.
            other => other.starts_with(&hooks),
        };
        if goes && !line.trim().is_empty() {
            out.push(line.to_owned());
        }
    }
    out.push(format!(
        "[projects.\"{project}\"]\ntrust_level = \"trusted\"\n"
    ));
    out.join("\n")
}

/// In the home of a koppi. It could put a link there.
fn replace(to: &Path, text: &str) -> Result<()> {
    let new = to.with_extension(format!("{}.new", std::process::id()));
    let _ = fs::remove_file(&new);
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&new);
    file.and_then(|mut file| file.write_all(text.as_bytes()))
        .and_then(|()| fs::rename(&new, to))
        .map_err(|err| format!("{}: {err}", to.display()))
}

/// Removes each link on the way from `top` to `path` below it.
fn drop_links(top: &Path, path: &Path) -> Result<()> {
    let mut at = top.to_owned();
    for part in path {
        at.push(part);
        if at.is_symlink() {
            fs::remove_file(&at).map_err(|err| format!("{}: {err}", at.display()))?;
        }
    }
    Ok(())
}

/// The places of the mounts in the home of the koppi. Podman would make them as its own root, and the user could not
/// delete them.
/// The one directory of /tmp that a koppi and the computer share, at the same path: `/tmp/x-dev-shop`.
fn shared_tmp(home: &Path, project: &str) -> PathBuf {
    let name = host_name(&machine_name(), &home.to_string_lossy(), project);
    Path::new("/tmp").join(name)
}

/// What podman mounts there. In a machine of koppi, podman runs on its host, which has the same home and not the same
/// `/tmp`: there the directory is in the home, and the path in `/tmp` leads to it.
fn make_shared(home: &Path, shared: &Path, uid: u32, is_remote: bool) -> Result<PathBuf> {
    if !is_remote {
        make_tmp(shared, uid)?;
        return Ok(shared.to_owned());
    }
    let own = home.join(".local/state/koppi/tmp");
    private(&own)?;
    let own = own.join(shared.file_name().unwrap_or_default());
    make_tmp(&own, uid)?;
    if fs::read_link(shared).is_ok_and(|to| to == own) {
        return Ok(own);
    }
    // An empty one is from a version that had it in /tmp here too. One with files stays, and is an error.
    let _ = fs::remove_dir(shared);
    std::os::unix::fs::symlink(&own, shared)
        .map_err(|err| format!("{}: {err}: look at it and remove it", shared.display()))?;
    Ok(own)
}

/// Everybody can write to /tmp: another user could have made it first, or a link in its place.
fn make_tmp(dir: &Path, uid: u32) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let failed = |err: std::io::Error| format!("{}: {err}", dir.display());
    match fs::DirBuilder::new().mode(0o700).create(dir) {
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
        other => other.map_err(failed)?,
    }
    let is = fs::symlink_metadata(dir).map_err(failed)?;
    if !is.is_dir() || is.uid() != uid || is.mode() & 0o077 != 0 {
        return Err(format!(
            "{} is not a directory of yours alone: look at it and remove it",
            dir.display()
        ));
    }
    Ok(())
}

fn make_places(home: &Path, state: &Path, mounts: &[Mount]) -> Result<()> {
    // From older versions.
    if state.join("dev").is_symlink() {
        let _ = fs::remove_file(state.join("dev"));
    }
    let home = home.to_string_lossy();
    for (index, mount) in mounts.iter().enumerate() {
        let is_in = |other: &Mount| other.to != home && Path::new(&mount.to).starts_with(&other.to);
        let Ok(path) = Path::new(&mount.to).strip_prefix(&*home) else {
            continue;
        };
        if path.as_os_str().is_empty() || mounts[..index].iter().any(is_in) {
            continue;
        }
        let place = state.join(path);
        drop_links(state, path)?;
        if Path::new(&mount.from).is_dir() {
            private(&place)?;
        } else if !place.exists() {
            if let Some(parent) = place.parent() {
                private(parent)?;
            }
            fs::write(&place, "").map_err(|err| format!("{}: {err}", place.display()))?;
        }
    }
    Ok(())
}

/// The conversation that `command` continues, when it began outside of a koppi: Codex and agy have those of all projects
/// in one place.
fn bring_talk(home: &Path, state: &Path, talks: &Path, project: &str, command: &[&str]) {
    let Some(id) = command.iter().find_map(|word| talk(word)) else {
        return;
    };
    let ending = format!("-{id}.jsonl");
    let top = home.join(".codex/sessions");
    for path in files_below(&top, 4) {
        let is_it = path.to_string_lossy().ends_with(&ending);
        if !is_it || path.starts_with(top.join("koppi")) {
            continue;
        }
        let mut line = String::new();
        let read = fs::File::open(&path)
            .and_then(|file| BufReader::new(file).take(1 << 20).read_line(&mut line));
        let first: Value = serde_json::from_str(&line).unwrap_or_default();
        // Another project would show itself here.
        let is_own = first["payload"]["cwd"]
            .as_str()
            .is_some_and(|cwd| Path::new(cwd).starts_with(project));
        if read.is_err() || !is_own {
            continue;
        }
        if let (Ok(below), Some(name)) = (path.strip_prefix(&top), path.file_name()) {
            let dir = talks.join(below.parent().unwrap_or(Path::new("")));
            // The same file, so that both sides have what comes next.
            let _ = private(&dir).map(|()| fs::hard_link(&path, dir.join(name)));
        }
    }
    let (from, to) = (home.join(AGY), state.join(AGY));
    if !agy_files(&to, id).iter().any(|name| to.join(name).exists())
        && agy_project(&from, id).is_some_and(|own| Path::new(&own).starts_with(project))
    {
        copy_agy(&from, &to, id);
    }
}

const AGY: &str = ".gemini/antigravity-cli";

/// The number of a conversation: `--resume <id>`, `--resume=<id>`, `resume <id>`.
fn talk(word: &str) -> Option<&str> {
    let id = word.rsplit('=').next()?;
    let fine = id.len() == 36
        && id.char_indices().all(|(at, c)| {
            if [8, 13, 18, 23].contains(&at) {
                c == '-'
            } else {
                c.is_ascii_hexdigit()
            }
        });
    fine.then_some(id)
}

fn files_below(dir: &Path, depth: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        match entry.file_type() {
            Ok(kind) if kind.is_file() => out.push(entry.path()),
            Ok(kind) if kind.is_dir() && depth > 0 => {
                out.extend(files_below(&entry.path(), depth - 1))
            }
            _ => {}
        }
    }
    out
}

/// The directory that agy has for a conversation in its list.
fn agy_project(agy: &Path, id: &str) -> Option<String> {
    // `id` is a number: see `talk`.
    let query =
        format!("select workspace_uris from conversation_summaries where conversation_id = '{id}'");
    let out = Command::new("python3")
        .args(["-I", "-c", "import sqlite3, sys\nfor row in sqlite3.connect(sys.argv[1], timeout=5).execute(sys.argv[2]): print(row[0])"])
        .arg(agy.join("conversation_summaries.db"))
        .arg(query)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    let start = text.find("file://")? + 7;
    let rest = &text[start..];
    Some(rest[..rest.find(['"', ',', ']', '\n']).unwrap_or(rest.len())].to_owned())
}

fn agy_files(agy: &Path, id: &str) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = ["db", "db-wal"]
        .iter()
        .map(|end| PathBuf::from(format!("conversations/{id}.{end}")))
        .collect();
    let top = Path::new("brain").join(id);
    // Not through a link that a koppi made.
    if !agy.join(&top).is_symlink() {
        let files = files_below(&agy.join(top), 6);
        all.extend(
            files
                .iter()
                .filter_map(|file| file.strip_prefix(agy).ok().map(Path::to_owned)),
        );
    }
    all
}

fn copy_agy(from: &Path, to: &Path, id: &str) {
    // An old one next to a new database would put its old pages into it.
    for end in ["db-wal", "db-shm"] {
        let _ = fs::remove_file(to.join(format!("conversations/{id}.{end}")));
    }
    for name in agy_files(from, id) {
        let mut options = fs::OpenOptions::new();
        let file = options
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(from.join(&name));
        let Ok(mut file) = file.and_then(|file| {
            if file.metadata()?.is_file() {
                Ok(file)
            } else {
                Err(std::io::ErrorKind::InvalidInput.into())
            }
        }) else {
            continue;
        };
        let place = to.join(&name);
        let new = place.with_extension("koppi-new");
        let _ = place.parent().map(private);
        let _ = fs::remove_file(&new);
        let out = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&new);
        let _ = out
            .and_then(|mut out| std::io::copy(&mut file, &mut out))
            .and_then(|_| fs::rename(&new, &place));
    }
}

/// At the end of a koppi: the conversations that agy had there since `start`, for the lists and the sync outside.
/// One of outside that another project has stays as it is.
fn keep_agy(home: &Path, state: &Path, project: &str, start: std::time::SystemTime) {
    let (from, to) = (state.join(AGY), home.join(AGY));
    // The koppi is gone, so no new link can come.
    if ["conversations", "brain"]
        .iter()
        .any(|name| drop_links(state, &Path::new(AGY).join(name)).is_err())
    {
        return;
    }
    for file in files_below(&from.join("conversations"), 0) {
        let id = file
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let is_new = file
            .metadata()
            .and_then(|data| data.modified())
            .is_ok_and(|time| time >= start);
        if !is_new || file.extension().is_none_or(|end| end != "db") || talk(&id) != Some(&id) {
            continue;
        }
        let there = to.join(format!("conversations/{id}.db"));
        // Another project has it, or it went on outside.
        let is_other = there.exists()
            && (agy_project(&to, &id).is_some_and(|own| !Path::new(&own).starts_with(project))
                || there
                    .metadata()
                    .and_then(|data| data.modified())
                    .is_ok_and(|time| {
                        file.metadata()
                            .and_then(|data| data.modified())
                            .is_ok_and(|own| time > own)
                    }));
        if !is_other {
            copy_agy(&from, &to, &id);
        }
    }
}

fn seed_agy(home: &Path, state: &Path, project: &str) -> Result<()> {
    let dir = state.join(".gemini/antigravity-cli");
    private(&dir)?;
    link(
        &format!("{LOGIN}/agy"),
        &dir.join("antigravity-oauth-token"),
    )?;
    let to = dir.join("settings.json");
    let own =
        fs::read_to_string(home.join(".gemini/antigravity-cli/settings.json")).unwrap_or_default();
    let own: Value = serde_json::from_str(&own).unwrap_or_default();
    let mut new = json!({ "trustedWorkspaces": [project] });
    for key in ["altScreenMode", "colorScheme", "model"] {
        if !own[key].is_null() {
            new[key] = own[key].clone();
        }
    }
    replace(&to, &new.to_string())?;
    // Else agy asks for a theme and shows its tour in each new project.
    let seen = ".gemini/antigravity-cli/cache/onboarding.json";
    if let Ok(text) = fs::read_to_string(home.join(seen)) {
        private(&dir.join("cache"))?;
        replace(&state.join(seen), &text)?;
    }
    Ok(())
}

/// Skills are often links into a project that the koppi does not see otherwise.
fn skills(home: &Path) -> Vec<Mount> {
    let dev = home.join("dev");
    let mut all: Vec<Mount> = Vec::new();
    for dir in [".claude/skills", ".codex/skills", ".gemini/config/skills"] {
        for entry in fs::read_dir(home.join(dir)).into_iter().flatten().flatten() {
            let path = entry.path();
            if !path.is_symlink() {
                continue;
            }
            if let Ok(real) = fs::canonicalize(&path)
                && real.join("SKILL.md").is_file()
                && let Ok(below) = real.strip_prefix(&dev)
            {
                let mount = Mount::new(&real, &real.to_string_lossy(), false);
                // All of `agents` is there already.
                if !below.starts_with("agents") && !all.contains(&mount) {
                    all.push(mount);
                }
            }
        }
    }
    all
}

/// The first program in the koppi, as root: makes the user, starts the ports, and holds the command.
pub fn inside(
    uid: &str,
    gid: &str,
    home: &str,
    project: &str,
    model: &str,
    command: &[&str],
) -> Result<i32> {
    if !entry::is_machine() {
        return begin(uid, gid, home, project, model, command);
    }
    let code = entry::close_kernel().and_then(|()| begin(uid, gid, home, project, model, command));
    entry::stop_machine(code.unwrap_or_else(|err| {
        eprintln!("koppi: {err}");
        125
    }))
}

fn begin(
    uid: &str,
    gid: &str,
    home: &str,
    project: &str,
    model: &str,
    command: &[&str],
) -> Result<i32> {
    // Before anything of the agent runs: only the first one that asks for the log gets it.
    let mut trail = net::outside("trail").ok_or("there is no log")?;
    let mut answer = [0];
    trail
        .read_exact(&mut answer)
        .map_err(|err| format!("the log: {err}"))?;
    entry::prepare(START, &[uid, home, project])?;
    let number = |text: &str| text.parse::<u32>().map_err(|err| err.to_string());
    let mut ports = Command::new("/run/koppi/bin/koppi")
        .args(["ports", model])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .uid(number(uid)?)
        .gid(number(gid)?)
        .process_group(0)
        .spawn()
        .map_err(|err| format!("the ports: {err}"))?;
    let out = ports.stdout.as_mut().ok_or("the ports have no output")?;
    out.read_exact(&mut answer)
        .map_err(|_| "the ports did not start")?;
    let mut all = Command::new("setpriv");
    all.args(["--reuid", "agent", "--regid", "agent", "--init-groups"]);
    entry::run(all.args(command), trail)
}

/// The first process of a koppi with systemd, which it becomes when all is there that systemd starts.
pub fn boot(uid: &str, home: &str, project: &str, model: &str) -> Result<()> {
    entry::prepare(START, &[uid, home, project, "systemd"])?;
    entry::prepare(SERVICES, &[uid, home, &service_environment(), model])?;
    Err(format!("systemd: {}", Command::new("/sbin/init").exec()))
}

/// Services do not have the environment of the agent, and without these they do not reach the web.
fn service_environment() -> String {
    let proxy = format!("http://127.0.0.1:{}", net::PROXY);
    let web = ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"];
    let own = ["NO_PROXY", "no_proxy"];
    let mut all: Vec<String> = web.map(|name| format!("{name}={proxy}")).to_vec();
    all.extend(own.map(|name| format!("{name}=127.0.0.1,localhost")));
    all.join(" ")
}

/// Waits in the koppi for the ports, and for the systemd of root and of the user.
pub fn ready(uid: &str) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(60);
    let places = [
        "/run/dbus/system_bus_socket".to_owned(),
        format!("/run/user/{uid}/bus"),
    ];
    loop {
        let missing = places.iter().find(|place| !Path::new(place).exists());
        let has_ports = [net::PROXY, git::PORT]
            .iter()
            .all(|port| TcpStream::connect(("127.0.0.1", *port)).is_ok());
        match missing {
            None if has_ports => return Ok(()),
            _ if Instant::now() < end => std::thread::sleep(Duration::from_millis(50)),
            Some(place) => return Err(format!("there is no {place}")),
            None => return Err("the ports are closed".into()),
        }
    }
}

pub fn ports(model: &str) -> Result<()> {
    net::listen(&numbers(model))?;
    let mut out = std::io::stdout();
    out.write_all(b".")
        .and_then(|()| out.flush())
        .map_err(|err| err.to_string())?;
    loop {
        std::thread::park();
    }
}

/// In a koppi that ran already.
pub fn more_ports(model: &str) -> Result<()> {
    if !net::listen_more(&numbers(model)) {
        return Ok(());
    }
    loop {
        std::thread::park();
    }
}

/// An agent in a koppi with systemd: tells its number of a process there, and becomes the command.
pub fn enter(model: &str, command: &[&str]) -> Result<()> {
    let _ = net::outside(&format!("here {}", std::process::id()));
    let end = Instant::now() + Duration::from_secs(10);
    for port in numbers(model) {
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            if Instant::now() > end {
                return Err(format!("the port {port} of the model is closed"));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let err = Command::new(command[0]).args(&command[1..]).exec();
    eprintln!("koppi: {}: {err}", command[0]);
    std::process::exit(127)
}

/// Ends an agent whose terminal closed, when the koppi goes on for others. Podman only ends its own side.
pub fn gone(agent: &str, process: &str) -> Result<()> {
    let number: i32 = process.parse().map_err(|_| "this is no process")?;
    let own = format!("{AGENT}={agent}");
    // The number could be that of another program by now.
    let is_there = || {
        fs::read(format!("/proc/{number}/environ")).is_ok_and(|all| {
            all.split(|byte| *byte == 0)
                .any(|each| each == own.as_bytes())
        })
    };
    for signal in [libc::SIGHUP, libc::SIGTERM, libc::SIGKILL] {
        if number < 2 || !is_there() {
            break;
        }
        // SAFETY: a plain call.
        unsafe { libc::kill(number, signal) };
        let end = Instant::now() + Duration::from_secs(2);
        while is_there() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    Ok(())
}

/// The files that count for a project: the one of the computer first, then that of ~/dev, its own last.
///
/// A koppi of the home or of `~/dev` has a last file of its own: a right for it must not be one for all projects.
fn configs(home: &Path, project: &str) -> Vec<PathBuf> {
    let all = home.join(OWN_CONFIG);
    let alone = |name: &str| all.with_file_name(name);
    let mut all = vec![all.clone()];
    if Path::new(project) == home {
        all.push(alone("home.toml"));
    }
    let Some(inside) = below_dev(home, project) else {
        return all;
    };
    let mut dir = home.join("dev");
    all.push(dir.join(CONFIG));
    for part in Path::new(&inside).components() {
        dir.push(part);
        all.push(dir.join(CONFIG));
    }
    if inside.is_empty() {
        all.push(alone("dev.toml"));
    }
    all
}

/// Never through a link, which a koppi could have made.
fn read_config(file: &Path) -> Result<Option<String>> {
    let failed = |err: std::io::Error| format!("{}: {err}", file.display());
    let opened = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(file);
    let opened = match opened {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        other => other.map_err(failed)?,
    };
    if !opened.metadata().map_err(failed)?.is_file() {
        return Err(format!("{} is not a file", file.display()));
    }
    let mut text = String::new();
    opened
        .take(LONGEST)
        .read_to_string(&mut text)
        .map_err(failed)?;
    Ok(Some(text))
}

/// In place: a koppi that runs shows this one file, and not a new one with its name.
fn write_config(file: &Path, text: &str) -> Result<()> {
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(file)
        .and_then(|mut opened| opened.write_all(text.as_bytes()))
        .map_err(|err| format!("{}: {err}", file.display()))
}

/// A koppi cannot make a file that is there.
fn make_config(file: &Path) -> Result<()> {
    match read_config(file)? {
        None => write_config(file, rights::TEMPLATE),
        Some(_) => Ok(()),
    }
}

/// Where the text is that the user said yes to.
fn approved(home: &Path, file: &Path) -> PathBuf {
    let name = file.to_string_lossy();
    let name = name.replace('%', "%25").replace('/', "%2F");
    home.join(APPROVED).join(name)
}

fn approve(home: &Path, file: &Path, text: &str) -> Result<()> {
    private(&home.join(APPROVED))?;
    write_config(&approved(home, file), text)
}

/// The text of a file, the one that the user said yes to, and whether the user has to look.
fn seen(home: &Path, file: &Path) -> Result<(String, String, bool)> {
    let now = read_config(file)?.unwrap_or_default();
    let old = read_config(&approved(home, file))?;
    let wrong = |why: String| format!("{}, {why}", file.display());
    let is_new = match &old {
        Some(old) => *old != now,
        None => Rights::of(&now).map_err(wrong)? != Rights::default(),
    };
    Ok((now, old.unwrap_or_default(), is_new))
}

/// Shows each file that came with a repository or changed, and asks once.
fn review(home: &Path, files: &[PathBuf]) -> Result<()> {
    for file in files {
        let (now, old, is_new) = seen(home, file)?;
        if !is_new {
            continue;
        }
        let name = file.strip_prefix(home).unwrap_or(file).display();
        if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
            eprintln!("koppi: ~/{name} waits for your yes, and gives nothing yet");
            continue;
        }
        eprintln!(
            "koppi: ~/{name} is new or changed:\n{}",
            changes(&old, &now)
        );
        eprint!("Allow this? [y/N] ");
        let mut line = String::new();
        std::io::stdin()
            .read_line(&mut line)
            .map_err(|err| err.to_string())?;
        if line.trim() == "y" {
            // What the user saw, and not what is there now.
            approve(home, file, &now)?;
        } else {
            eprintln!("koppi: it gives nothing");
        }
    }
    Ok(())
}

/// Where the approved repositories of the projects in a directory are. It is no real file.
fn inner_list(project: &Path) -> PathBuf {
    project.join(".git/koppi-projects")
}

/// The projects in the directory: their `koppi.toml`, and the repositories that they push to. The koppi can make a
/// project with any address, so an address counts only after the user saw it.
fn review_inner(home: &Path, project: &Path) -> Result<()> {
    let dirs = inner(project);
    let mut files = Vec::new();
    for file in dirs.iter().map(|dir| dir.join(CONFIG)) {
        match seen(home, &file) {
            Ok(_) => files.push(file),
            Err(why) => eprintln!("koppi: {why}: it gives nothing"),
        }
    }
    review(home, &files)?;

    let mut now: Vec<String> = dirs.iter().filter_map(|dir| git::origin(dir)).collect();
    now.sort_unstable();
    now.dedup();
    let list = inner_list(project);
    let old = read_config(&approved(home, &list))?.unwrap_or_default();
    let old: Vec<&str> = old.lines().collect();
    let (mut fine, new): (Vec<String>, Vec<String>) = now
        .into_iter()
        .partition(|name| old.contains(&name.as_str()));
    if !new.is_empty() {
        if std::io::stdin().is_terminal() && std::io::stderr().is_terminal() {
            eprintln!(
                "koppi: the projects in this directory push to these repositories:\n  {}",
                new.join("\n  ")
            );
            eprint!("Allow this in koppis of this directory? [y/N] ");
            let mut line = String::new();
            std::io::stdin()
                .read_line(&mut line)
                .map_err(|err| err.to_string())?;
            if line.trim() == "y" {
                fine.extend(new);
            } else {
                eprintln!("koppi: a push to them asks");
            }
        } else {
            eprintln!(
                "koppi: {} repositories of the projects wait for your yes: a push to them asks",
                new.len()
            );
        }
    }
    if fine.len() != old.len() || fine.iter().any(|name| !old.contains(&name.as_str())) {
        approve(home, &list, &(fine.join("\n") + "\n"))?;
    }
    Ok(())
}

/// What the projects in the directory add: the repositories that the user saw, and the rights of their files.
/// Not their commands: these are for the directory of that project.
fn inner_rights(home: &Path, project: &Path) -> Result<Rights> {
    let mut all = Rights::default();
    let list = read_config(&approved(home, &inner_list(project)))?.unwrap_or_default();
    all.repo.extend(list.lines().filter_map(git::repository));
    for dir in inner(project) {
        // One that is wrong gives nothing. The start said so.
        let Ok((now, _, false)) = seen(home, &dir.join(CONFIG)) else {
            continue;
        };
        let Ok(mut own) = Rights::of(&now) else {
            continue;
        };
        own.run.clear();
        let tight = own.tight();
        (own.internet, own.clipboard) = (tight.internet, tight.clipboard);
        (own.vm, own.systemd) = (tight.vm, tight.systemd);
        all = all.and(&own);
    }
    Ok(all)
}

/// The lines that went and came, without comments and what could change the terminal.
fn changes(old: &str, new: &str) -> String {
    let lines = |text: &str| -> Vec<String> {
        text.lines()
            .map(|line| line.split('#').next().unwrap_or_default().trim_end())
            .filter(|line| !line.is_empty())
            .map(|line| line.chars().filter(|c| !c.is_control()).collect())
            .collect()
    };
    let (old, new) = (lines(old), lines(new));
    let gone = old.iter().filter(|line| !new.contains(line));
    let come = new.iter().filter(|line| !old.contains(line));
    let mut out: Vec<String> = gone.map(|line| format!("  - {line}")).collect();
    out.extend(come.map(|line| format!("  + {line}")));
    if out.is_empty() {
        out.push("  only comments or the order".into());
    }
    out.join("\n")
}

/// The files are read for each question, so that a new right works at once. One that the user did not see only
/// makes the koppi tighter.
fn rights_of(home: &Path, project: &str) -> Result<Rights> {
    let mut rights = Rights::default();
    for file in configs(home, project) {
        let (now, old, is_new) = seen(home, &file)?;
        let wrong = |why: String| format!("{}, {why}", file.display());
        let now = Rights::of(&now).map_err(wrong)?;
        rights = if is_new {
            let old = Rights::of(&old).unwrap_or_default();
            rights.and(&old.tight()).and(&now.tight())
        } else {
            rights.and(&now)
        };
    }
    if reach_of(&home.to_string_lossy(), project) == Ok(Reach::Project) {
        rights = rights.and(&inner_rights(home, Path::new(project))?);
    }
    for path in &mut rights.file {
        if let Some(rest) = path.strip_prefix("~/") {
            *path = home.join(rest).to_string_lossy().into_owned();
        }
    }
    Ok(rights)
}

fn below_dev(home: &Path, project: &str) -> Option<String> {
    let inside = Path::new(project).strip_prefix(home.join("dev")).ok()?;
    Some(inside.to_string_lossy().into_owned())
}

/// The settings of Claude name all projects and their last questions: only this one goes in.
fn seed_claude(home: &Path, state: &Path, project: &str) -> Result<()> {
    let to = state.join(".claude.json");
    let from = home.join(".claude.json");
    let own = !to.is_symlink() && to.exists();
    if !own && !from.exists() {
        return Ok(());
    }
    let filter = if own {
        ".projects[$project].hasTrustDialogAccepted = true"
    } else {
        "{hasCompletedOnboarding, lastOnboardingVersion, theme, installMethod, autoUpdates, \
         projects: {($project): {hasTrustDialogAccepted: true}}} | with_entries(select(.value != null))"
    };
    let out = Command::new("jq")
        .args(["--arg", "project", project, filter])
        .arg(if own { &to } else { &from })
        .output()
        .map_err(|err| format!("jq: {err}"))?;
    if !out.status.success() {
        return Err("the settings of Claude cannot be read".into());
    }
    replace(&to, &String::from_utf8_lossy(&out.stdout))
}

// --- questions and answers ---

#[derive(Default)]
struct Agents {
    here: Vec<Arc<Agent>>,
    /// The last one went away, and the koppi ends.
    is_closed: bool,
    /// When the first agy came. What it leaves is for after the end.
    agy: Option<std::time::SystemTime>,
}

/// One agent of a koppi, as it is outside.
struct Agent {
    /// Also the name of its directory.
    name: String,
    /// The process that became podman.
    pid: u32,
    /// With its control socket, and what tyttyy looks for.
    run: PathBuf,
    command: Vec<String>,
    model: Vec<u16>,
    /// Codex talks to its model itself, with the login in this directory.
    codex: Option<PathBuf>,
    has_agy: bool,
    /// Its process in the koppi, as it says.
    inner: AtomicU32,
    is_gone: AtomicBool,
}

impl Agent {
    fn is_open(&self) -> bool {
        // The same number could belong to another program later.
        fs::read_to_string(format!("/proc/{}/comm", self.pid))
            .is_ok_and(|name| ["podman", "koppi"].contains(&name.trim()))
    }

    fn is_agy(&self) -> bool {
        self.command.first().is_some_and(|name| name == "agy")
    }
}

/// Outside, one for each koppi: takes its questions and waits for the user. Ends with the koppi.
/// What the threads of the one that answers need.
struct Outside {
    dir: PathBuf,
    /// Of this koppi: gone at its end.
    run: PathBuf,
    project: String,
    container: String,
    /// With systemd, more agents can come.
    has_systemd: bool,
    agents: Mutex<Agents>,
    /// The start came to its end.
    was_live: AtomicBool,
    /// The agents that wait for the question with this number.
    askers: Mutex<HashMap<u32, Vec<String>>>,
    log: Arc<Log>,
    has_trail: AtomicBool,
    has_browser: AtomicBool,
    /// Whoever copies the logins.
    logins: Mutex<()>,
    /// The number of the next command of `tool`.
    tools: AtomicU32,
    /// What the user gave to this koppi only.
    extra: Mutex<Rights>,
    /// What the user allowed until this koppi ends, such as `run ./build.sh`, and its files as they were in the question.
    session: Mutex<HashMap<String, Files>>,
    /// How many questions the judge got.
    judged: AtomicU32,
    /// The questions that wait for the user, or for one that takes the answer.
    asked: Mutex<HashMap<String, Arc<Asked>>>,
}

impl Outside {
    fn agents(&self) -> Vec<Arc<Agent>> {
        self.agents
            .lock()
            .map(|agents| agents.here.clone())
            .unwrap_or_default()
    }

    /// Takes away the agents that ended, and says whether one is left.
    fn has_agents(self: &Arc<Self>) -> bool {
        let Ok(mut agents) = self.agents.lock() else {
            return false;
        };
        let (here, gone) = std::mem::take(&mut agents.here)
            .into_iter()
            .partition(|agent| agent.is_open());
        agents.here = here;
        agents.is_closed = agents.here.is_empty();
        let gone: Vec<Arc<Agent>> = gone;
        if agents.is_closed {
            // From now on a new agent waits for the end, and then starts a new koppi.
            let was_live = fs::rename(self.run.join(LIVE), self.run.join(ENDING)).is_ok();
            self.was_live.store(was_live, Ordering::Relaxed);
        }
        for agent in gone {
            if !self.has_systemd {
                continue;
            }
            self.log.event("left", json!({ "agent": agent.name }));
            let _ = fs::remove_dir_all(self.run.join("login").join(&agent.name));
            // The one of the koppi stays until its end.
            if agent.run != self.run {
                agent.is_gone.store(true, Ordering::Relaxed);
                // Wakes the thread of the socket.
                let _ = UnixStream::connect(agent.run.join(CONTROL));
                let _ = fs::remove_dir_all(&agent.run);
            }
            if agents.is_closed {
                continue;
            }
            // Its process can still be there, when only the terminal closed. The end of the koppi would end it too.
            let container = self.container.clone();
            std::thread::spawn(move || {
                let inner = agent.inner.load(Ordering::Relaxed).to_string();
                // Not as root, which cannot read the environment of others without SYS_PTRACE.
                let _ = Command::new("podman")
                    .args(["exec", "--user=agent", &container])
                    .args(["/run/koppi/bin/koppi", "gone", &agent.name, &inner])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            });
        }
        !agents.is_closed
    }

    /// One more agent, which [`join`] asks for.
    fn take(self: &Arc<Self>, request: &Value) -> Result<()> {
        if !self.has_systemd {
            return Err("it has no systemd".into());
        }
        let text = |key: &str| request[key].as_str().unwrap_or_default();
        let name = text("agent");
        let is_name = |c: char| c.is_ascii_alphanumeric() || c == '-';
        let pid = request["pid"].as_u64().and_then(|pid| pid.try_into().ok());
        let run = self.dir.join(name);
        let (Some(pid), false, true) = (pid, name.is_empty(), name.chars().all(is_name)) else {
            return Err("this is no agent".into());
        };
        let words = request["command"].as_array().into_iter().flatten();
        let agent = Arc::new(Agent {
            name: name.to_owned(),
            pid,
            run,
            command: words.filter_map(Value::as_str).map(str::to_owned).collect(),
            model: numbers(text("model")),
            codex: request["codex"].as_str().map(PathBuf::from),
            has_agy: request["agy"] == true,
            inner: AtomicU32::new(0),
            is_gone: AtomicBool::new(false),
        });
        let mut agents = self.agents.lock().map_err(|_| "the agents are broken")?;
        if agents.is_closed {
            return Err(ENDS.into());
        }
        serve_control(self, &agent)?;
        self.log
            .event("joined", json!({ "agent": name, "command": agent.command }));
        if agent.is_agy() && agents.agy.is_none() {
            agents.agy = Some(std::time::SystemTime::now());
        }
        agents.here.push(agent);
        drop(agents);
        self.copy_logins();
        Ok(())
    }

    /// Codex and agy have one login in a koppi: that of the first agent that brought one.
    fn copy_logins(&self) {
        let _alone = self.logins.lock();
        let agents = self.agents();
        let codex = agents.iter().find_map(|agent| agent.codex.as_deref());
        let has_agy = agents.iter().any(|agent| agent.has_agy);
        if let Ok(home) = home() {
            copy_logins(&home, &self.run, codex, has_agy);
        }
    }

    /// Whether the question belongs into the conversation of this agent. One of nobody that is here belongs to all.
    fn is_asked_by(&self, number: u32, agent: &str) -> bool {
        let askers = self.askers.lock().map(|all| all.get(&number).cloned());
        let askers = askers.ok().flatten().unwrap_or_default();
        let agents = self.agents();
        let is_here = |name: &String| agents.iter().any(|agent| agent.name == *name);
        askers.iter().any(|name| name == agent) || !askers.iter().any(is_here)
    }

    fn rights(&self) -> Result<Rights> {
        let extra = self.extra.lock().map_err(|_| "the rights are broken")?;
        Ok(rights_of(&home()?, &self.project)?.and(&extra))
    }

    fn give(&self, key: &str, value: &str, always: bool) -> Result<()> {
        self.log.event(
            "given",
            json!({ "right": key, "what": value, "always": always }),
        );
        if always {
            let home = home()?;
            return add_right(&home, &self.project, key, value);
        }
        if key == "run" {
            let files = self.files(key, value);
            let mut session = self.session.lock().map_err(|_| "the rights are broken")?;
            session.insert(format!("{key} {value}"), files);
            return Ok(());
        }
        let mut extra = self.extra.lock().map_err(|_| "the rights are broken")?;
        extra.push(key, value)
    }

    /// The files of the project that a command names, as they are now. Empty for all else.
    fn files(&self, name: &str, what: &str) -> Files {
        match home() {
            Ok(home) if name == "run" => {
                let shared = shared_tmp(&home, &self.project);
                judge::named(Path::new(&self.project), &shared, what)
            }
            _ => Files::new(),
        }
    }

    /// The files of what the user allowed until this koppi ends.
    fn allowed(&self, name: &str, what: &str) -> Option<Files> {
        let session = self.session.lock().ok()?;
        session.get(&format!("{name} {what}")).cloned()
    }

    /// Takes the answers that count until this koppi ends, also when nobody waits for them.
    fn take_session(&self) {
        let Ok(mut questions) = self.asked.lock() else {
            return;
        };
        questions.retain(|_, asked| {
            if asked.said() != Some(Said::Session) {
                return true;
            }
            asked.forget();
            if let Ok(mut session) = self.session.lock() {
                session.insert(asked.what.clone(), asked.files.clone());
            }
            self.log
                .event("given", json!({ "what": asked.what, "until": "the end" }));
            false
        });
    }
}

/// The control socket of one agent.
fn serve_control(all: &Arc<Outside>, agent: &Arc<Agent>) -> Result<()> {
    let socket = agent.run.join(CONTROL);
    let control = UnixListener::bind(&socket).map_err(|err| err.to_string())?;
    let (all, agent) = (all.clone(), agent.clone());
    std::thread::spawn(move || {
        for stream in control.incoming().flatten() {
            if agent.is_gone.load(Ordering::Relaxed) {
                break;
            }
            let (all, agent) = (all.clone(), agent.clone());
            std::thread::spawn(move || control_client(stream, &all, &agent));
        }
    });
    Ok(())
}

fn kill(container: &str) {
    let _ = Command::new("podman")
        .args(["kill", container])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

pub fn answers(
    pid: &str,
    project: &str,
    model: &str,
    own: &str,
    log: &str,
    container: &str,
    runtime: &str,
) -> Result<()> {
    use std::os::fd::AsFd;
    let stdin = std::io::stdin();
    let listener = stdin
        .as_fd()
        .try_clone_to_owned()
        .map_err(|err| err.to_string())?;
    let listener = UnixListener::from(listener);
    listener
        .set_nonblocking(true)
        .map_err(|err| err.to_string())?;
    let container = container.to_owned();
    let dir = questions()?;
    let name = container.clone();
    // What it does not have in its arguments is in its environment, as in that of the agent.
    let command = std::env::var("AGENTLEMAN_KOPPI_ARGS").unwrap_or_default();
    let first = Arc::new(Agent {
        name: own.to_owned(),
        pid: pid.parse().map_err(|_| "this is no process")?,
        run: dir.join(own),
        command: serde_json::from_str(&command).unwrap_or_default(),
        model: numbers(model),
        codex: std::env::var_os("CODEX_HOME").map(PathBuf::from),
        has_agy: std::env::var_os("AGY_CLI_FORCE_FILE_TOKEN_STORAGE").is_some(),
        inner: AtomicU32::new(0),
        is_gone: AtomicBool::new(false),
    });
    let has_systemd = runtime == "systemd";
    let all = Arc::new(Outside {
        run: dir.join(own),
        dir,
        project: project.to_owned(),
        has_systemd,
        was_live: AtomicBool::new(false),
        agents: Mutex::new(Agents {
            here: vec![first.clone()],
            agy: first.is_agy().then(std::time::SystemTime::now),
            ..Agents::default()
        }),
        askers: Mutex::default(),
        log: Arc::new(Log::new(
            Path::new(log),
            Stops::default(),
            Box::new(move || kill(&name)),
        )?),
        container,
        // With systemd nobody asks for the log before the agent is there, and the agent could write to it.
        has_trail: AtomicBool::new(has_systemd),
        has_browser: AtomicBool::new(false),
        logins: Mutex::default(),
        tools: AtomicU32::new(0),
        judged: AtomicU32::new(0),
        extra: Mutex::default(),
        session: Mutex::default(),
        asked: Mutex::default(),
    });
    serve_control(&all, &first)?;
    let mut looked = Instant::now();
    while all.has_agents() {
        if looked.elapsed() > Duration::from_millis(700) {
            looked = Instant::now();
            let agents = all.agents();
            for agent in &agents {
                show_session(&all.run, agent, agents.len() == 1);
            }
            all.take_session();
            forget_questions(&all, Asked::is_old);
            all.copy_logins();
        }
        match listener.accept() {
            Ok((stream, _)) => {
                let all = all.clone();
                std::thread::spawn(move || client(stream, &all));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    forget_questions(&all, |_| true);
    // The terminal closed, but the container of podman goes on by itself.
    let remove = || {
        let _ = Command::new("podman")
            .args(["rm", "--force", "--ignore", "--time=2", &all.container])
            .stdout(Stdio::null())
            .status();
    };
    remove();
    if has_systemd && !all.was_live.load(Ordering::Relaxed) {
        // The start broke off, and podman could still be about to make the container.
        std::thread::sleep(Duration::from_secs(3));
        remove();
    }
    let home = home()?;
    // The koppi is gone, so nothing in its home changes any more.
    let agy = all.agents.lock().ok().and_then(|agents| agents.agy);
    if let Some(start) =
        agy.filter(|_| reach_of(&home.to_string_lossy(), project) != Ok(Reach::Home))
    {
        let state = home
            .join(".local/state/koppi/homes")
            .join(claude_name(project));
        keep_agy(&home, &state, project, start);
    }
    let _ = fs::remove_file(all.run.join(ENDING));
    if all.has_browser.load(Ordering::Relaxed) {
        end_browser(&all.run.join("tools"));
    }
    all.log.event("end", json!({}));
    // First what is large. The koppi could have left something in the others that does not go away.
    let _ = fs::remove_dir_all(all.run.join("bin"));
    let _ = fs::remove_dir_all(&all.run);
    // Nobody waits any more, and a review that fails is only one less.
    let _ = judge::learn(&home, project, Path::new(log));
    Ok(())
}

fn client(mut stream: UnixStream, all: &Arc<Outside>) -> Option<()> {
    let no =
        |mut stream: UnixStream, why: String| stream.write_all(format!("n{why}").as_bytes()).ok();
    let mut line = match read_line(&mut stream) {
        Ok(line) => line,
        Err(why) => return no(stream, why),
    };
    let mut who = String::new();
    if let Some(name) = line.strip_prefix("agent ") {
        who = name.to_owned();
        line = match read_line(&mut stream) {
            Ok(line) => line,
            Err(why) => return no(stream, why),
        };
    }
    let has_model = |port: &u16| all.agents().iter().any(|agent| agent.model.contains(port));
    match line.split_once(' ').unwrap_or((&line, "")) {
        ("trail", "") => trail(stream, all),
        ("github", "") => github(stream, all),
        ("here", number) => {
            let agents = all.agents();
            let agent = agents.iter().find(|agent| agent.name == who)?;
            agent.inner.store(number.parse().ok()?, Ordering::Relaxed);
            Some(())
        }
        ("model", port) => match port.parse().ok().filter(has_model) {
            None => no(stream, "there is no model".into()),
            Some(port) => match TcpStream::connect(("127.0.0.1", port)) {
                Ok(tcp) => {
                    stream.write_all(b"y").ok()?;
                    net::model(stream, tcp, &all.log)
                }
                Err(err) => no(stream, err.to_string()),
            },
        },
        ("tool", "") => match tool(&mut stream, all, &who) {
            Ok(()) => Some(()),
            Err(why) => {
                all.log.event("refused", json!({ "tool": why }));
                no(stream, why)
            }
        },
        ("clipboard", what) => match clipboard::read(what) {
            Ok(data) => {
                all.log
                    .event("clipboard", json!({ "what": what, "size": data.len() }));
                stream.write_all(b"y").ok()?;
                stream.write_all(&data).ok()
            }
            // An agent also looks when there is none: this is no try to get out.
            Err(why) => no(stream, why),
        },
        ("rights", "") => match all.rights() {
            Ok(rights) => {
                let mut text = format!("y{}", rights.show());
                for what in session_rights(all) {
                    text += &format!("# until this koppi ends: {what}\n");
                }
                stream.write_all(text.as_bytes()).ok()
            }
            Err(why) => no(stream, why),
        },
        ("mcp", name) => match server(all, name) {
            Ok(there) => {
                all.log.event("mcp", json!({ "to": name }));
                stream.write_all(b"y").ok()?;
                stream.set_read_timeout(None).ok()?;
                let from = stream.try_clone().ok()?;
                let end = stream.try_clone().ok()?;
                let _ = net::pipe(from, stream, there);
                // The one that still reads from the koppi ends too.
                end.shutdown(std::net::Shutdown::Both).ok()
            }
            Err(why) => {
                all.log.event("refused", json!({ "mcp": name, "why": why }));
                no(stream, why)
            }
        },
        ("copy", size) => match copy(&mut stream, all, size) {
            Ok(size) => {
                all.log.event("copy", json!({ "size": size }));
                stream.write_all(b"y").ok()
            }
            Err(why) => {
                all.log.event("refused", json!({ "copy": why }));
                no(stream, why)
            }
        },
        ("connect", name) => match reach(all, name) {
            Ok(tcp) => {
                all.log.event("connect", json!({ "to": name }));
                stream.write_all(b"y").ok()?;
                let log = all.log.clone();
                net::join(stream, tcp, move |size| log.sent(size));
                Some(())
            }
            Err(why) => {
                all.log.event("refused", json!({ "to": name, "why": why }));
                no(stream, why)
            }
        },
        _ => {
            all.log.event("question", json!({ "what": line }));
            match answer(&mut stream, all, &who, &line) {
                Ok(secret) => {
                    all.log.event("secret", json!({ "what": line }));
                    stream.write_all(&[b"y", &secret[..]].concat()).ok()
                }
                Err(why) => {
                    all.log
                        .event("refused", json!({ "what": line, "why": why }));
                    no(stream, why)
                }
            }
        }
    }
}

/// Text of the koppi for the clipboard. The first yes says that the text may come.
fn copy(stream: &mut UnixStream, all: &Outside, size: &str) -> Result<usize> {
    if all.rights()?.clipboard != Some(true) {
        return Err(
            "the clipboard is closed. To ask the user: koppi ask clipboard -- <why>. What counts now: koppi rights"
                .into(),
        );
    }
    let size = clipboard::size(size)?;
    stream.write_all(b"y").map_err(|err| err.to_string())?;
    let mut data = vec![0; size];
    stream
        .read_exact(&mut data)
        .map_err(|err| format!("the text did not come: {err}"))?;
    clipboard::write(&data)?;
    Ok(size)
}

/// An MCP server of the computer. It hears first, from here, which project calls and what that one may, so the koppi cannot say
/// it. What a right means is for the server.
fn server(all: &Outside, name: &str) -> Result<UnixStream> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is not set")?;
    server_in(&Path::new(&dir).join("mcpd"), all, name)
}

fn server_in(dir: &Path, all: &Outside, name: &str) -> Result<UnixStream> {
    if !rights::is_server(name) {
        return Err(format!("{name:?} is no name of an MCP server"));
    }
    let mut there = UnixStream::connect(dir.join(format!("{name}.sock")))
        .map_err(|_| format!("the MCP server {name} does not run on this computer"))?;
    let dev = home()?.join("dev");
    let project = Path::new(&all.project);
    let project = project.strip_prefix(dev).unwrap_or(project);
    let caller = json!({ "method": "caller", "params": {
        "project": project.to_string_lossy(), "grants": all.rights()?.grants(name),
    } });
    there
        .write_all(format!("{caller}\n").as_bytes())
        .map_err(|err| format!("{name}: {err}"))?;
    Ok(there)
}

/// Inside a koppi: an MCP server outside, on stdin and stdout.
pub fn mcp(name: &str) -> Result<()> {
    let mut stream = net::outside(&format!("mcp {name}")).ok_or("this is not in a koppi")?;
    wait(&mut stream)?;
    net::pipe(std::io::stdin(), std::io::stdout(), stream).map_err(|err| err.to_string())
}

/// `mailbox` or `web3` for the koppi.
fn tool(stream: &mut UnixStream, all: &Outside, who: &str) -> Result<()> {
    let plea = Plea {
        who,
        ..Plea::default()
    };
    let failed = |err: std::io::Error| err.to_string();
    let mut lines = BufReader::new(stream.try_clone().map_err(failed)?);
    let request = tools::request(&mut lines)?;
    let mut words = vec![request.program.clone()];
    words.extend(request.plan.args.iter().cloned());
    let is_hook = request.program == "agentleman";
    if !is_hook {
        all.log
            .event("tool", json!({ "args": words, "profile": request.profile }));
    }
    match &request.plan.needs {
        tools::Needs::Nothing => {}
        tools::Needs::Right(key, value) => {
            if !all.rights()?.has(key, value) {
                wait_for_yes(stream, all, key, value, &plea)?;
                all.give(key, value, false)?;
            }
        }
        tools::Needs::Yes(text) => wait_for_yes(stream, all, "do", text, &plea)?,
    }
    if request.program == "web3" && !has_word("web3", b"WEB3_MOUNT") {
        return Err(
            "this web3 is too old for a koppi: its browser would see all of the home".into(),
        );
    }
    // In the home: a browser is a container of the host.
    let top = all.run.join("tools");
    let dir = top.join(all.tools.fetch_add(1, Ordering::Relaxed).to_string());
    private(&dir)?;
    let args = request.place(&dir)?;
    let mut command = if request.program == "web3" {
        all.has_browser.store(true, Ordering::Relaxed);
        let mut web3 = web3(all);
        web3.envs((!request.profile.is_empty()).then_some(("WEB3_PROFILE", &request.profile)));
        web3
    } else {
        Command::new(&request.program)
    };
    let agents = all.agents();
    let own = agents.iter().find(|agent| agent.name == who);
    if let Some(agent) = own.or(agents.first()).filter(|_| is_hook) {
        for name in ["AGENTLEMAN_KOPPI", "AGENTLEMAN_BOX"] {
            command
                .env(format!("{name}_PID"), agent.pid.to_string())
                .env(format!("{name}_ARGS"), json!(agent.command).to_string());
        }
    }
    let mut child = command
        .args(&args)
        .current_dir(dir.join("out"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("{}: {err}", request.program))?;
    if let Some(mut stdin) = child.stdin.take()
        && is_hook
    {
        let input = tools::payload(&request.input, |path| outside_path(all, path));
        let _ = stdin.write_all(input.as_bytes());
    }
    let out = child.wait_with_output().map_err(failed)?;
    stream.write_all(b"y").map_err(failed)?;
    let done = tools::respond(stream, &out, &dir);
    let _ = fs::remove_dir_all(&dir);
    done
}

/// The container of web3 that sees `files`. Not killed at once, so that a profile is written.
fn end_browser(files: &Path) {
    let filter = format!("--filter=volume={}", files.display());
    let Ok(out) = Command::new("podman")
        .args(["ps", "--quiet", &filter])
        .output()
    else {
        return;
    };
    for id in String::from_utf8_lossy(&out.stdout).split_whitespace() {
        let _ = Command::new("podman")
            .args(["rm", "--force", "--ignore", "--time=10", id])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// The browser of this koppi: a container of its own, which sees only the files of the commands.
fn web3(all: &Outside) -> Command {
    let mut command = Command::new("web3");
    command
        .env("WEB3_SESSION", all.container.trim_start_matches("koppi-"))
        .env("WEB3_MOUNT", all.run.join("tools"))
        .env("WEB3_NO_OPEN", "1")
        .env("WEB3_NO_DEV_MOUNT", "1")
        .env_remove("WEB3_PROFILE")
        .env_remove("WEB3_ATTACH");
    command
}

/// Where a conversation of the koppi is outside.
fn outside_path(all: &Outside, path: &str) -> Option<String> {
    let home = home().ok()?;
    let name = claude_name(&all.project);
    let state = home.join(".local/state/koppi/homes").join(&name);
    let below = Path::new(path).strip_prefix(&home).ok()?;
    let conversations = Path::new(".claude/projects").join(&name);
    if reach_of(&home.to_string_lossy(), &all.project) == Ok(Reach::Home) {
        // The same path on both sides, but only for conversations.
        let mut tops = [".claude/projects", ".codex/sessions", AGY].iter();
        let top = home.join(tops.find(|top| below.starts_with(top))?);
        let real = fs::canonicalize(path).ok()?;
        let is_in = real.starts_with(fs::canonicalize(top).ok()?);
        return is_in.then(|| real.to_string_lossy().into_owned());
    }
    let (top, rest) = if let Ok(rest) = below.strip_prefix(&conversations) {
        (home.join(&conversations), rest)
    } else if let Ok(rest) = below.strip_prefix(".codex/sessions") {
        (home.join(".codex/sessions/koppi").join(&name), rest)
    } else {
        (state.join(AGY), below.strip_prefix(AGY).ok()?)
    };
    let real = fs::canonicalize(top.join(rest)).ok()?;
    let is_in = real.starts_with(fs::canonicalize(top).ok()?);
    is_in.then(|| real.to_string_lossy().into_owned())
}

/// Whether a program knows a setting: an old one would not say that it does not.
fn has_word(program: &str, word: &[u8]) -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let file = std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|file| file.is_file());
    file.and_then(|file| fs::read(file).ok())
        .is_some_and(|data| data.windows(word.len()).any(|part| part == word))
}

/// Inside a koppi: runs `mailbox` or `web3` outside.
pub fn use_tool(program: &str, args: &[&str]) -> Result<i32> {
    let mut stream = net::outside("tool").ok_or("this is not in a koppi")?;
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    tools::ask(&mut stream, program, &args)
}

/// `tyttyy` finds the conversation of Claude in `sessions/<pid>.json`, with the process that it
/// sees: that of podman. The one of the koppi has the number that Claude has there.
fn show_session(run: &Path, agent: &Agent, is_only: bool) -> Option<()> {
    let files = fs::read_dir(run.join("sessions")).ok()?.flatten();
    let files = files.filter(|file| file.path().extension().is_some_and(|end| end == "json"));
    let newest = || files.max_by_key(|file| file.metadata().and_then(|data| data.modified()).ok());
    let inner = agent.inner.load(Ordering::Relaxed);
    let own = run.join("sessions").join(format!("{inner}.json"));
    let file = if inner != 0 && own.exists() {
        own
    } else if is_only {
        newest()?.path()
    } else {
        return None;
    };
    // The koppi could put a link there.
    let mut options = fs::OpenOptions::new();
    let file = options
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(file)
        .ok()?;
    let mut text = String::new();
    file.take(64 << 10).read_to_string(&mut text).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let word = |key: &str| {
        let text = value[key].as_str().unwrap_or_default();
        let fine = |c: char| c.is_ascii_alphanumeric() || c == '-';
        if text.chars().all(fine) { text } else { "" }.to_owned()
    };
    let own = json!({ "sessionId": word("sessionId"), "status": word("status") }).to_string();
    let to = agent
        .run
        .join("claude/sessions")
        .join(format!("{}.json", agent.pid));
    if fs::read_to_string(&to).is_ok_and(|old| old == own) {
        return Some(());
    }
    let new = to.with_extension("new");
    fs::write(&new, own)
        .and_then(|()| fs::rename(&new, &to))
        .ok()
}

/// The user, through a program outside such as pytty: one JSON line, and one as the answer.
fn control_client(mut stream: UnixStream, all: &Arc<Outside>, agent: &Agent) -> Option<()> {
    let mut line = String::new();
    BufReader::new(stream.try_clone().ok()?)
        .take(16 << 10)
        .read_line(&mut line)
        .ok()?;
    let request: Value = serde_json::from_str(&line).unwrap_or_default();
    let done = control(&request, all, agent).unwrap_or_else(|why| json!({ "error": why }));
    stream.write_all(format!("{done}\n").as_bytes()).ok()
}

fn control(request: &Value, all: &Arc<Outside>, agent: &Agent) -> Result<Value> {
    let text = |key: &str| request[key].as_str().unwrap_or_default();
    let always = request["always"] == true;
    match text("do") {
        "state" => {
            // Waits until it is not what the other side knows.
            let wait = request["wait"].as_u64().unwrap_or(0).min(20_000);
            let until = Instant::now() + Duration::from_millis(wait);
            loop {
                let state = state(all, &agent.name)?;
                if state["is"].as_str() != Some(text("known")) || Instant::now() >= until {
                    return Ok(state);
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        "answer" => {
            let number = request["number"].as_u64().ok_or("which question?")?;
            let own = own_questions(all, &agent.name)
                .into_iter()
                .any(|each| each["number"] == number);
            if !own {
                return Err("this question does not wait any more".into());
            }
            let answer = match request["yes"] == true {
                false => Answer::No,
                true if always => Answer::Always,
                true if request["session"] == true => Answer::Session,
                true => Answer::Once,
            };
            say(&number.to_string(), answer)?;
            Ok(json!({ "done": true }))
        }
        "give" => {
            let (key, value) = (text("right"), text("what").trim());
            check_right(key, value)?;
            if !always && (key == "see" || key == "change") {
                return Err(
                    "a koppi sees another project from its next start: give it always".into(),
                );
            }
            all.give(key, value, always)?;
            Ok(json!({ "done": true }))
        }
        "join" => {
            all.take(request)?;
            Ok(json!({ "done": true }))
        }
        "kill" => {
            all.log.event("stopped", json!({ "why": "the user" }));
            kill(&all.container);
            Ok(json!({ "done": true }))
        }
        _ => Err("this is not known".into()),
    }
}

/// A right that the user writes by hand.
fn check_right(key: &str, value: &str) -> Result<()> {
    let fine = match key {
        "net" => is_rule(value),
        "file" => check_path(value).is_ok(),
        "repo" => git::repository(value).is_some(),
        "token" => lease(value).map(|_| true)?,
        "mail" | "web" => value == "*" || check_name(value).is_ok(),
        "mcp" => rights::is_grant(value),
        "pass" => !value.is_empty() && check_name(value.trim_end_matches("/*")).is_ok(),
        "see" | "change" => home()?.join("dev").join(value).is_dir(),
        "run" => !value.is_empty(),
        _ => false,
    };
    fine.then_some(()).ok_or_else(|| match key {
        "net" => "this is no address, such as example.org".into(),
        "repo" => "this is no repository, such as owner/name".into(),
        "see" | "change" => "this is no project below ~/dev".into(),
        "mcp" => "this is no right of an MCP server, such as shop/orders:read".into(),
        _ => "this cannot be given".into(),
    })
}

/// An address, all below one, or `*`.
fn is_rule(text: &str) -> bool {
    text == "*" || net::target(text.strip_prefix("*.").unwrap_or(text)).is_some()
}

/// The full path of a file, in the one way that the user can read well.
fn check_path(path: &str) -> Result<()> {
    check_name(path)?;
    let mut parts = path.split('/');
    let is_full = parts.next() == Some("");
    let fine = |part: &str| !part.is_empty() && part != ".";
    (is_full && parts.all(fine))
        .then_some(())
        .ok_or_else(|| "a file is named by its full path, such as /home/me/key".into())
}

/// The file that the user said yes to, and not one that a link of the koppi leads to.
fn read_file(path: &str) -> Result<Vec<u8>> {
    use std::os::fd::AsRawFd;
    let failed = |err: std::io::Error| format!("{path}: {err}");
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(failed)?;
    let real = fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd())).map_err(failed)?;
    if real != Path::new(path) {
        return Err(format!(
            "{path} is a link to another place: ask for that one"
        ));
    }
    let data = file.metadata().map_err(failed)?;
    if !data.is_file() || data.len() > LONGEST {
        return Err(format!("{path} is not a file of at most 1 MB"));
    }
    let mut out = Vec::new();
    file.take(LONGEST).read_to_end(&mut out).map_err(failed)?;
    Ok(out)
}

/// A command of the koppi on the computer of the user, who read and allowed all of this line. Gives what it
/// said, and an error has that too.
fn run_outside(project: &Path, line: &str) -> Result<Vec<u8>> {
    let out = Command::new("sh")
        .args(["-c", &format!("exec 2>&1\n{line}")])
        .current_dir(project)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("sh: {err}"))?;
    if out.status.success() {
        return Ok(out.stdout);
    }
    // The koppi reads 1000 bytes of an error: the end says why.
    let text = String::from_utf8_lossy(&out.stdout);
    let skip = text.chars().count().saturating_sub(200);
    let end: String = text.chars().skip(skip).collect();
    Err(format!("{}: {end}", out.status))
}

fn own_questions(all: &Outside, agent: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for (number, text) in waiting(&all.dir) {
        let mut lines = text.lines();
        let (Some(what), Some(_), Some(own)) = (lines.next(), lines.next(), lines.next()) else {
            continue;
        };
        let mut more = lines.skip(1);
        let why = more.next().unwrap_or_default();
        let wish = more.next().unwrap_or_default();
        if own == all.container
            && all.is_asked_by(number, agent)
            && let Some((kind, what)) = question(what)
        {
            out.push(json!({
                "number": number, "kind": kind, "what": what, "why": why, "wish": wish,
                "means": meaning(kind, what), "session": can_session(&text),
            }));
        }
    }
    out
}

/// What the user allowed until this koppi ends, in the same order each time.
fn session_rights(all: &Outside) -> Vec<String> {
    let session = all.session.lock();
    let mut out: Vec<String> = session.map_or(Vec::new(), |list| list.keys().cloned().collect());
    out.sort();
    out
}

fn state(all: &Outside, agent: &str) -> Result<Value> {
    let extra = all
        .extra
        .lock()
        .map_err(|_| "the rights are broken")?
        .clone();
    let home = home()?;
    let mut rights = Vec::new();
    let file = rights_of(&home, &all.project);
    let wrong = file.as_ref().err().cloned();
    for (list, always) in [(file.unwrap_or_default(), true), (extra, false)] {
        for (right, what) in list.all() {
            rights.push(json!({ "right": right, "what": what, "always": always }));
        }
    }
    for each in session_rights(all) {
        let (right, what) = each.split_once(' ').unwrap_or((&each, ""));
        rights.push(json!({ "right": right, "what": what, "always": false }));
    }
    let state = json!({
        "project": below_dev(&home, &all.project),
        "repo": git::origin(Path::new(&all.project)),
        "questions": own_questions(all, agent),
        "agents": all.agents().len(),
        "rights": rights,
        "wrong": wrong,
    });
    // The state is its own number: it is short, and a hash could be the same by accident.
    let is = state.to_string();
    let mut state = state;
    state["is"] = is.into();
    Ok(state)
}

/// Each program of the koppi, before it starts. Only the first process of the koppi gets this: it asks
/// before there is an agent.
fn trail(mut stream: UnixStream, all: &Outside) -> Option<()> {
    if all.has_trail.swap(true, Ordering::SeqCst) {
        all.log.event("refused", json!({ "what": "a second log" }));
        return None;
    }
    stream.set_read_timeout(None).ok()?;
    stream.write_all(b"y").ok()?;
    let mut lines = BufReader::new(stream.try_clone().ok()?);
    loop {
        let mut line = String::new();
        // A line has an end, because the first process cuts what is too long.
        if !matches!(lines.read_line(&mut line), Ok(1..)) {
            break;
        }
        let what = serde_json::from_str(&line).unwrap_or_else(|_| json!({ "unclear": line }));
        let goes = all.log.event("exec", what);
        if stream.write_all(if goes { b"y" } else { b"n" }).is_err() {
            break;
        }
    }
    // The koppi ends with its first process. If it did not, it would be without a log.
    kill(&all.container);
    None
}

/// The repositories of GitHub for which the koppi has the login: that of the project, those of the
/// projects that it can change, and those that the rights name.
fn repositories(home: &Path, project: &str, rights: &Rights) -> Vec<String> {
    let mut all: Vec<String> = rights
        .repo
        .iter()
        .filter_map(|name| git::repository(name))
        .collect();
    all.extend(git::origin(Path::new(project)));
    all.extend(
        rights
            .change
            .iter()
            .filter_map(|name| git::origin(&home.join("dev").join(name))),
    );
    all
}

fn github(mut stream: UnixStream, all: &Outside) -> Option<()> {
    let head = Head::read(&mut stream).ok()??;
    stream.set_read_timeout(None).ok()?;
    let (method, target) = head.words();
    let refused = |stream: &mut UnixStream, why: &str| {
        all.log
            .event("refused", json!({ "github": target, "why": why }));
        git::refuse(stream, why);
        Some(())
    };
    let Some(wish) = git::wish(method, target) else {
        return refused(&mut stream, "only git is possible here");
    };
    let rights = home().and_then(|home| Ok((all.rights()?, home)));
    let (rights, home) = match rights {
        Ok(all) => all,
        Err(why) => return refused(&mut stream, &why),
    };
    let name = &wish.repository;
    let login = repositories(&home, &all.project, &rights).contains(name);
    // Others can be read as anybody can, if the internet is open that far.
    let is_open = rights.reaches("github.com", 443);
    if !login && (wish.is_push || !is_open) {
        let why = format!("{name} is closed. To ask the user: koppi ask repo {name}");
        return refused(&mut stream, &why);
    }
    let how = if wish.is_push { "push" } else { "fetch" };
    all.log.event(
        "git",
        json!({ "repo": name, "how": how, "login": login, "path": wish.path }),
    );
    match git::pass_on(&mut stream, &head, &wish, login, &all.run) {
        Ok(size) => all.log.sent(size),
        Err(why) => {
            all.log.event("git", json!({ "repo": name, "broke": why }));
            git::refuse(&mut stream, &why);
        }
    }
    Some(())
}

/// A connection to a place that the rights of the directory name.
fn reach(all: &Outside, name: &str) -> Result<TcpStream> {
    let (host, port) = net::target(name).ok_or("this is no address")?;
    let rights = all.rights()?;
    let is_codex = all.agents().iter().any(|agent| agent.codex.is_some());
    let is_model = is_codex && port == 443 && CODEX_HOSTS.contains(&host.as_str());
    if !is_model && !rights.reaches(&host, port) {
        let port = if port == 443 {
            String::new()
        } else {
            format!(":{port}")
        };
        return Err(format!(
            "{host} is closed. To ask the user: koppi ask net {host}{port}"
        ));
    }
    net::connect(&host, port)
}

fn read_line(stream: &mut UnixStream) -> Result<String> {
    let failed = |err: std::io::Error| err.to_string();
    stream.set_nonblocking(false).map_err(failed)?;
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(failed)?;
    let mut byte = [0];
    let mut bytes = Vec::new();
    while bytes.len() < 1100 && stream.read(&mut byte).map_err(failed)? == 1 && byte[0] != b'\n' {
        bytes.push(byte[0]);
    }
    String::from_utf8(bytes).map_err(|_| "this is not text".into())
}

/// What the agent says besides the question itself.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Plea<'a> {
    /// The agent that asks.
    who: &'a str,
    /// In its own words. A command has it in the question.
    why: &'a str,
    /// It proposes to allow this for good.
    is_lasting: bool,
    /// It proposes to allow this until the koppi ends.
    is_session: bool,
    /// What koppi says of the files of a command that was allowed for good. Not from the agent.
    news: &'a str,
}

/// `[--always|--session] <name> <which> [-- <why>]`: the name, which one, and the rest.
fn plea(text: &str) -> Option<(&str, &str, Plea<'_>)> {
    let short = text.trim().strip_prefix("--always ");
    let session = text.trim().strip_prefix("--session ");
    let (name, rest) = question(short.or(session).unwrap_or(text))?;
    let name = match name {
        "read" => "see",
        "write" => "change",
        other => other,
    };
    let (rest, why) = match name {
        "run" => (rest, ""),
        _ => match rest.strip_prefix("-- ") {
            Some(why) => ("", why),
            None => rest.split_once(" -- ").unwrap_or((rest, "")),
        },
    };
    let is_lasting = short.is_some() || name == "see" || name == "change";
    Some((
        name,
        rest.trim(),
        Plea {
            who: "",
            why: why.trim(),
            is_lasting,
            is_session: session.is_some(),
            news: "",
        },
    ))
}

fn answer(stream: &mut UnixStream, all: &Outside, who: &str, text: &str) -> Result<Vec<u8>> {
    all.take_session();
    let (name, rest, plea) = plea(text).ok_or("this is no question")?;
    let plea = &Plea { who, ..plea };
    let home = home()?;
    // What is only for this koppi does not answer the wish for more.
    let rights = if plea.is_lasting {
        rights_of(&home, &all.project)?
    } else {
        all.rights()?
    };
    if plea.is_lasting && !["see", "change"].contains(&name) {
        let what = if name == "run" {
            reason(rest).map_or(rest, |(_, command)| command)
        } else {
            rest
        };
        rights::add("", name, what).map_err(|why| {
            format!(
                "this cannot be allowed for good: {why}. A command can be a script of the project"
            )
        })?;
    }
    if name == "see" || name == "change" {
        let top = home.join("dev");
        let project = rest.strip_prefix("~/dev/").unwrap_or(rest);
        let project = Path::new(project)
            .strip_prefix(&top)
            .map_or(project.into(), |path| path.to_string_lossy());
        let project = project.trim_end_matches('/');
        check_right(name, project)?;
        rights::add("", name, project)?;
        let has = |list: &[String]| list.iter().any(|each| each == project);
        if !has(&rights.change) && !(name == "see" && has(&rights.see)) {
            wait_for_yes(stream, all, name, project, plea)?;
        }
        return Ok(
            format!("~/dev/{project} is there from the next start of the koppi\n").into_bytes(),
        );
    }
    if name == "clipboard" {
        if rights.clipboard != Some(true) {
            wait_for_yes(stream, all, name, rest, plea)?;
            let mut extra = all.extra.lock().map_err(|_| "the rights are broken")?;
            extra.clipboard = Some(true);
        }
        return Ok(b"the clipboard is open for wl-copy\n".to_vec());
    }
    if name == "net" {
        // A yes opens the place for this koppi, or for the directory.
        if !is_rule(rest) {
            return Err("this is no address".into());
        }
        let is_open = net::target(rest).is_some_and(|(host, port)| rights.reaches(&host, port));
        if !is_open && !rights.net.iter().any(|rule| rule == rest) {
            wait_for_yes(stream, all, name, rest, plea)?;
            // With `always` it is in the file now.
            all.give("net", rest, false)?;
        }
        return Ok(format!("{rest} is open\n").into_bytes());
    }
    if name == "repo" {
        let repository = git::repository(rest).ok_or("this is no repository: owner/name")?;
        if !repositories(&home, &all.project, &rights).contains(&repository) {
            wait_for_yes(stream, all, name, &repository, plea)?;
            all.give("repo", &repository, false)?;
        }
        return Ok(format!("{repository} is open\n").into_bytes());
    }
    if name == "mcp" {
        check_right(name, rest)?;
        if !rights.has(name, rest) {
            wait_for_yes(stream, all, name, rest, plea)?;
            all.give(name, rest, false)?;
        }
        return Ok(format!("{rest} is open from the next connection\n").into_bytes());
    }
    if name == "file" {
        check_path(rest)?;
        if !rights.has(name, rest) && all.allowed(name, rest).is_none() {
            wait_for_yes(stream, all, name, rest, plea)?;
        }
        return read_file(rest);
    }
    if name == "run" {
        let (_, command) =
            reason(rest).ok_or("say why, for the user: koppi ask run <why> -- '<command>'")?;
        // The reason is of the agent and can change: only the command and its files count.
        let project = Path::new(&all.project);
        let shared = shared_tmp(&home, &all.project);
        let before = judge::named(project, &shared, command);
        let has = rights.has(name, command);
        let news = match all.allowed(name, command) {
            Some(files) if files == before => None,
            _ if has => news(&home, &all.project, command),
            Some(files) => Some(format!(
                "You allowed it until this koppi ends, and since then this changed:{}",
                changed(&files, &before)
            )),
            None => Some(String::new()),
        };
        if let Some(news) = news {
            let can_last = judge::watched(project, &shared, command).is_some();
            if plea.is_lasting && !can_last {
                return Err("this cannot be allowed for good, because koppi cannot see when its files change: \
                            name one script of the project, without cd, quotes or variables".into());
            }
            let plea = Plea {
                is_lasting: plea.is_lasting || (has && can_last && !news.is_empty()),
                is_session: plea.is_session || (!has && !news.is_empty()),
                news: &news,
                ..*plea
            };
            wait_for_yes(stream, all, name, rest, &plea)?;
            if judge::named(project, &shared, command) != before {
                return Err("its files changed after the question: ask again".into());
            }
        }
        all.log.event("outside", json!({ "command": command }));
        return run_outside(Path::new(&all.project), command);
    }
    let account = rights.account(rest);
    let (rest, command) = if name == "token" {
        (account.as_str(), lease(&account)?)
    } else {
        (rest, give(name, rest)?)
    };
    if !rights.has(name, rest) && all.allowed(name, rest).is_none() {
        wait_for_yes(stream, all, name, rest, plea)?;
    }
    let out = Command::new(&command[0])
        .args(&command[1..])
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("{}: {err}", command[0]))?;
    if !out.status.success() {
        return Err(format!("{} failed", command[0]));
    }
    Ok(out.stdout)
}

/// What the judge says, for what a model may decide.
fn judged(
    stream: &mut UnixStream,
    all: &Outside,
    name: &str,
    rest: &str,
) -> Option<(judge::Verdict, &'static str)> {
    if !["net", "repo", "run"].contains(&name) {
        return None;
    }
    if all.judged.fetch_add(1, Ordering::Relaxed) >= judge::MOST {
        return None;
    }
    let home = home().ok()?;
    let logs = home
        .join(".local/state/koppi/log")
        .join(claude_name(&all.project));
    let history = judge::history(&logs);
    // Also tells whether the one that asked is still there.
    let goes_on = || stream.write_all(b".").is_ok();
    let shared = shared_tmp(&home, &all.project);
    judge::judge(&home, &all.project, &shared, &history, name, rest, goes_on)
}

/// Outside: the newest answers of the judge in all projects, the last one at the end.
pub fn judge_said(most: usize) -> Result<()> {
    if Path::new(ASK).exists() {
        return Err("the answers are outside of the koppi".into());
    }
    let home = home()?;
    let logs = home.join(".local/state/koppi/log");
    let inside = |dir: &Path| fs::read_dir(dir).into_iter().flatten().flatten();
    let mut all = Vec::new();
    for file in inside(&logs).flat_map(|project| inside(&project.path())) {
        let text = fs::read(file.path()).unwrap_or_default();
        let text = String::from_utf8_lossy(&text);
        all.extend(audit::answers(&text, |project| place(&home, project)));
    }
    all.sort();
    if all.is_empty() {
        println!("the judge has not answered anything yet");
    }
    for (_, text) in &all[all.len().saturating_sub(most)..] {
        println!("{text}");
    }
    Ok(())
}

/// Outside, to try it: what the judge would say of a question of this project.
pub fn try_judge(text: &str) -> Result<()> {
    let project = std::env::current_dir().map_err(|err| err.to_string())?;
    let (name, rest) = question(text).ok_or("this is no question")?;
    let (home, project) = (home()?, project.to_string_lossy());
    let shared = shared_tmp(&home, &project);
    let said = judge::judge(&home, &project, &shared, &[], name, rest, || true)
        .ok_or("there is no judge: make ~/.config/koppi/judge.md")?;
    let (verdict, by) = said;
    let (said, why) = verdict.parts();
    println!("{said}: {why} ({by})");
    Ok(())
}

/// Outside: reads the newest log of this project now, and not only at the end of the koppi.
pub fn look() -> Result<()> {
    let project = std::env::current_dir().map_err(|err| err.to_string())?;
    let home = home()?;
    judge::learn(&home, &project.to_string_lossy(), &newest_log(&project)?)?;
    judge::notes(&home, None)
}

/// Outside: what koppis lack.
pub fn notes(done: Option<&str>) -> Result<()> {
    judge::notes(&home()?, done)
}

/// Until the user said yes. The question stays when the one that asked is gone, such as after a `timeout`:
/// the next one that asks for the same gets the answer.
///
/// When the judge says yes to one that the agent wants for good, it goes on at once. The question stays as an offer:
/// the user can allow it for good, or not look at it.
fn wait_for_yes(
    stream: &mut UnixStream,
    all: &Outside,
    name: &str,
    rest: &str,
    plea: &Plea,
) -> Result<()> {
    // A mail or a change of the calendar is done by the one that asks: without it there is nothing to allow.
    let is_kept = name != "do";
    let text = format!("{name} {rest}");
    // A question is for the files that it was asked with: the user could have read them.
    let what = subject(name, rest);
    let files = all.files(name, what);
    let before = all
        .asked
        .lock()
        .map_err(|_| "the questions are broken")?
        .get(&text)
        .filter(|asked| !asked.is_old() && asked.files == files)
        .cloned();
    let waits = before.as_ref().is_some_and(|asked| !asked.is_offer);
    let mut note = String::new();
    let full = if plea.why.is_empty() {
        rest.to_owned()
    } else {
        format!("{rest} -- {}", plea.why)
    };
    if !waits && let Some((verdict, by)) = judged(stream, all, name, &full) {
        let (said, why) = verdict.parts();
        all.log.event(
            "judge",
            json!({ "what": text, "verdict": said, "why": why, "by": by }),
        );
        match verdict {
            judge::Verdict::Allow(why) => {
                let is_wish = plea.is_lasting || (plea.is_session && has_session(name));
                if is_wish && before.is_none() {
                    let note = format!("allowed it: {why}");
                    let asked = Asked::new(all, name, rest, files, &note, plea, true)?;
                    let mut questions = all.asked.lock().map_err(|_| "the questions are broken")?;
                    if let Some(old) = questions.insert(text, Arc::new(asked)) {
                        old.forget();
                    }
                }
                return Ok(());
            }
            judge::Verdict::Deny(why) => return Err(format!("the judge of koppi said no: {why}")),
            judge::Verdict::Ask(why) => note = why,
        }
    }
    let asked = if is_kept {
        let mut questions = all.asked.lock().map_err(|_| "the questions are broken")?;
        let old = questions.get(&text).filter(|asked| !asked.is_old());
        match old.filter(|asked| !asked.is_offer && asked.files == files) {
            Some(asked) => asked.clone(),
            None => {
                let asked = Arc::new(Asked::new(all, name, rest, files, &note, plea, false)?);
                // The judge does not say yes any more, so the offer becomes a question. Or the files changed.
                if let Some(old) = questions.insert(text.clone(), asked.clone()) {
                    old.forget();
                }
                asked
            }
        }
    } else {
        Arc::new(Asked::new(all, name, rest, files, &note, plea, false)?)
    };
    if let Ok(mut askers) = all.askers.lock()
        && let Some(own) = askers.get_mut(&asked.number)
        && !own.iter().any(|name| name == plea.who)
        && all.agents().iter().any(|agent| agent.name == plea.who)
    {
        own.push(plea.who.to_owned());
    }
    let mut said = asked.said();
    if said.is_none() {
        // The loop sees when nobody is there.
        let _ = stream.write_all(format!("?{}\n", asked.number).as_bytes());
    }
    while said.is_none() {
        // Also tells whether the one that asked is still there.
        if stream.write_all(b".").is_err() {
            if !is_kept {
                asked.forget();
            }
            return Err("nobody waits for this any more".into());
        }
        std::thread::sleep(Duration::from_millis(200));
        said = asked.said();
    }
    all.take_session();
    if is_kept {
        let mut questions = all.asked.lock().map_err(|_| "the questions are broken")?;
        // One yes is for one answer: another one could have taken it.
        if questions
            .get(&text)
            .is_some_and(|own| Arc::ptr_eq(own, &asked))
        {
            questions.remove(&text);
        }
    }
    asked.forget();
    let answer = match said {
        Some(Said::Yes) => "yes",
        Some(Said::Session) => "session",
        Some(Said::Gone) => "nobody",
        _ if asked.start.elapsed() > PATIENCE => "nobody",
        _ => "no",
    };
    all.log
        .event("answer", json!({ "what": text, "said": answer }));
    match said {
        Some(Said::Session) => Ok(()),
        Some(Said::Gone) => Err("its files changed after the question: ask again".into()),
        // A right is for the whole koppi, a secret for one command.
        Some(Said::Yes)
            if ![
                "net",
                "repo",
                "mail",
                "web",
                "mcp",
                "see",
                "change",
                "clipboard",
            ]
            .contains(&name)
                && asked.used.swap(true, Ordering::Relaxed) =>
        {
            Err("another command got the answer: ask again".into())
        }
        Some(Said::Yes) => Ok(()),
        _ if asked.start.elapsed() > PATIENCE => Err("nobody answered".into()),
        _ => Err("the user said no".into()),
    }
}

/// The last line of a question for which nobody waits.
const OFFER: &str = "offer";

/// The last line of a question whose answer can count until the koppi ends, and what is in the file of that answer.
/// A koppi that runs an older version does not write it.
const SESSION: &str = "session";

/// The name and the text of each file that a command names.
type Files = Vec<(String, String)>;

/// What a question got.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Said {
    No,
    Yes,
    /// Yes, until the koppi ends.
    Session,
    /// Another question took its place, or the koppi ended.
    Gone,
}

/// What the user can say.
#[derive(Clone, Copy, PartialEq)]
pub enum Answer {
    No,
    Once,
    Session,
    Always,
}

/// These have a yes for one time and one until the koppi ends. A yes to the others is until the end anyway.
fn has_session(name: &str) -> bool {
    ["run", "pass", "token", "file"].contains(&name)
}

/// What a right is for: a command without the reason.
fn subject<'a>(name: &str, rest: &'a str) -> &'a str {
    match name {
        "run" => reason(rest).map_or(rest, |(_, command)| command),
        _ => rest,
    }
}

/// A question to the user. Its files are the question and the answer.
struct Asked {
    number: u32,
    dir: PathBuf,
    start: Instant,
    /// Stays when the files are gone: more than one command can wait.
    answer: Mutex<Option<Said>>,
    /// Its number can be that of another question now.
    is_gone: AtomicBool,
    /// The right, such as `run ./build.sh`, and its files when it was asked.
    what: String,
    files: Files,
    /// Whether somebody has the yes.
    used: AtomicBool,
    /// Nobody waits: the judge said yes, and the user can say it for longer.
    is_offer: bool,
}

impl Asked {
    fn new(
        all: &Outside,
        name: &str,
        rest: &str,
        files: Files,
        note: &str,
        plea: &Plea,
        is_offer: bool,
    ) -> Result<Self> {
        let session = if has_session(name) { SESSION } else { "" };
        let wish = match (is_offer, plea.is_lasting) {
            (true, _) => OFFER,
            (_, true) => "always",
            _ if plea.is_session => session,
            _ => "",
        };
        let (project, container, why) = (&all.project, &all.container, plea.why);
        let text = format!(
            "{name} {rest}\n{project}\n{container}\n{note}\n{why}\n{wish}\n{}\n{session}\n",
            json!(plea.news)
        );
        let number = new_question(&all.dir, &text)?;
        if let Ok(mut askers) = all.askers.lock() {
            let is_here = all.agents().iter().any(|agent| agent.name == plea.who);
            let who = is_here.then(|| plea.who.to_owned());
            askers.insert(number, who.into_iter().collect());
        }
        Ok(Self {
            number,
            dir: all.dir.clone(),
            start: Instant::now(),
            answer: Mutex::default(),
            is_gone: AtomicBool::new(false),
            what: format!("{name} {}", subject(name, rest)),
            files,
            used: AtomicBool::new(false),
            is_offer,
        })
    }

    fn file(&self, end: &str) -> PathBuf {
        self.dir.join(format!("{}.{end}", self.number))
    }

    /// The answer, if there is one. After a long time it is no.
    fn said(&self) -> Option<Said> {
        let mut answer = self.answer.lock().ok()?;
        if answer.is_none() {
            if self.is_old() {
                *answer = Some(Said::No);
            } else if self.is_gone.load(Ordering::Relaxed) {
                *answer = Some(Said::Gone);
            } else if self.file("no").exists() {
                *answer = Some(Said::No);
            } else if let Ok(text) = fs::read_to_string(self.file("yes")) {
                let is_session = text.trim() == SESSION;
                *answer = Some(if is_session { Said::Session } else { Said::Yes });
            }
        }
        *answer
    }

    fn is_old(&self) -> bool {
        self.start.elapsed() > PATIENCE
    }

    fn forget(&self) {
        if self.is_gone.swap(true, Ordering::Relaxed) {
            return;
        }
        for end in ["ask", "yes", "no"] {
            let _ = fs::remove_file(self.file(end));
        }
    }
}

fn forget_questions(all: &Outside, which: impl Fn(&Asked) -> bool) {
    if let Ok(mut questions) = all.asked.lock() {
        questions.retain(|_, asked| {
            let goes = which(asked);
            if goes {
                asked.forget();
            }
            !goes
        });
    }
}

fn new_question(dir: &Path, text: &str) -> Result<u32> {
    for number in 1..1000 {
        let path = dir.join(format!("{number}.ask"));
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path);
        if let Ok(mut file) = file {
            // An answer that was too late for the last question with this number.
            for old in ["yes", "no"] {
                let _ = fs::remove_file(dir.join(format!("{number}.{old}")));
            }
            file.write_all(text.as_bytes())
                .map_err(|err| err.to_string())?;
            return Ok(number);
        }
    }
    Err("there are too many questions".into())
}

/// Inside a koppi: prints the secret when the user says yes.
pub fn ask(words: &[&str]) -> Result<()> {
    let mut stream = net::way_out().map_err(|_| "this is not in a koppi")?;
    let failed = |err: std::io::Error| err.to_string();
    stream
        .write_all(format!("{}\n", words.join(" ")).as_bytes())
        .map_err(failed)?;
    wait(&mut stream)?;
    std::io::copy(&mut stream.take(LONGEST), &mut std::io::stdout()).map_err(failed)?;
    Ok(())
}

/// Inside a koppi: until the user said yes. What comes next is the answer.
pub fn wait(stream: &mut impl Read) -> Result<()> {
    let failed = |err: std::io::Error| err.to_string();
    let mut kind = [0];
    loop {
        if stream.read(&mut kind).map_err(failed)? == 0 {
            return Err("the koppi has no answers any more".into());
        }
        match kind[0] {
            b'?' => {
                let mut number = String::new();
                let mut byte = [0];
                while stream.read(&mut byte).map_err(failed)? == 1 && byte[0] != b'\n' {
                    number.push(byte[0] as char);
                }
                eprintln!(
                    "koppi: waiting for the user, outside of the koppi: koppi allow {number}. The question \
                     stays when this command ends: run it again to get the answer"
                );
            }
            b'.' => {}
            b'y' => return Ok(()),
            _ => {
                let mut why = String::new();
                stream.take(1000).read_to_string(&mut why).map_err(failed)?;
                return Err(why);
            }
        }
    }
}

/// The questions that wait, and their numbers.
fn waiting(dir: &Path) -> Vec<(u32, String)> {
    let files = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut all: Vec<(u32, String)> = files
        .filter_map(|file| {
            let name = file.file_name();
            let number = name.to_str()?.strip_suffix(".ask")?.parse().ok()?;
            // Answered, and nobody took the answer yet.
            let has = |end: &str| dir.join(format!("{number}.{end}")).exists();
            if has("yes") || has("no") {
                return None;
            }
            Some((number, fs::read_to_string(file.path()).ok()?))
        })
        .collect();
    all.sort_unstable();
    all
}

/// Outside: shows the questions that wait.
pub fn asks() -> Result<()> {
    let home = home()?;
    for (number, text) in waiting(&questions()?) {
        println!("{number}  {}\n", explain(&home, &text).trim_start());
    }
    Ok(())
}

/// The directory of a koppi, as the user knows it.
fn place(home: &Path, project: &str) -> String {
    match Path::new(project).strip_prefix(home) {
        Ok(inside) if inside.as_os_str().is_empty() => "your whole home".into(),
        Ok(inside) if inside == Path::new("dev") => "~/dev, all projects".into(),
        Ok(inside) => format!("~/{}", inside.display()),
        Err(_) => project.to_owned(),
    }
}

/// What the koppi gets with a yes, and what can go wrong. For somebody who does not know koppi.
fn meaning(name: &str, rest: &str) -> String {
    match name {
        "net" => "Programs in the koppi can connect to this address, and send data there.".into(),
        "repo" => "Its git can fetch and push there with your GitHub login, which it never sees. A push can\n\
                   change or delete branches and start what runs on a push. Nothing else of GitHub is open."
            .into(),
        "token" => "The login goes into the koppi. Until it expires, the agent can do all that it allows.".into(),
        "pass" => "The password goes into the koppi. The agent sees it and can use it anywhere.".into(),
        "file" => "The text of the file goes into the koppi. The agent sees it.".into(),
        "mail" => "It can search and read all mail and the calendar of this account, also codes for logins.\n\
                   Each mail that it wants to send asks you again."
            .into(),
        "web" if rest == "none" => "It gets a browser without any of your logins.".into(),
        "web" => "It gets a browser with the logins of this profile, and can do on those sites what you can.".into(),
        "mcp" => {
            let (server, own) = rest.split_once('/').unwrap_or((rest, ""));
            let all = if own.ends_with('*') { " and all that begins so" } else { "" };
            format!(
                "It can do with the program {server} on this computer what {server} lets one with the right\n\
                 {own}{all} do. What needs your own yes there still asks you."
            )
        }
        "run" => "This runs outside of the koppi with all your rights, also the files of the project that it\n\
                  uses, which the agent can write."
            .into(),
        "see" => "It can read all files of this project, from its next start.".into(),
        "change" => "It can read and change all files of this project, and push to its repository, from its\n\
                     next start."
            .into(),
        "clipboard" => "It can replace what is in your clipboard with text. It cannot read text from there.".into(),
        "do" => "It happens once, with your account.".into(),
        _ => String::new(),
    }
}

/// Who asks, for what, why, and what a yes does.
fn explain(home: &Path, text: &str) -> String {
    let line = |number: usize| text.lines().nth(number).unwrap_or_default();
    let (name, rest) = question(line(0)).unwrap_or(("?", ""));
    let (mut why, mut command) = (line(4), "");
    let what = match name {
        "net" => format!("reach {rest}"),
        "repo" => format!("read and change the GitHub repository {rest}"),
        "token" => format!("get the login {rest}"),
        "file" => format!("read the file {rest}"),
        "pass" => format!("get the password {rest}"),
        "mail" => format!("read the mail of {rest}"),
        "web" => format!("use the browser profile {rest}"),
        "mcp" => format!("use {rest}"),
        "see" => format!("read the project ~/dev/{rest}"),
        "change" => format!("read and change the project ~/dev/{rest}"),
        "clipboard" => "put text into your clipboard".into(),
        "run" => {
            (why, command) = reason(rest).unwrap_or(("", rest));
            "run a command on this computer".into()
        }
        "do" => rest.to_owned(),
        _ => format!("{name} {rest}"),
    };
    let is_offer = line(5) == OFFER;
    let mut out = format!(
        "  The agent in {} {} {}\n",
        place(home, line(1)),
        if is_offer {
            "may now, this time,"
        } else {
            "wants to"
        },
        what.trim()
    );
    let mut add = |title: &str, text: &str| {
        if !text.is_empty() {
            out += &format!("\n  {title:<6} {}\n", text.replace('\n', "\n         "));
        }
    };
    add(
        "Why",
        match why {
            "" if name == "do" => "",
            "" => "it does not say why",
            why => why,
        },
    );
    if !command.is_empty() {
        add("Runs", &steps(command));
    }
    add(
        "New",
        &serde_json::from_str::<String>(line(6)).unwrap_or_default(),
    );
    add("Means", &meaning(name, rest));
    add("Judge", line(3));
    add(
        "Asks",
        match line(5) {
            "always" => "to have this for good",
            SESSION => "to have this until this koppi ends",
            OFFER => {
                "to have this without a question. Nobody waits: the judge says yes or no each time until then"
            }
            _ => "",
        },
    );
    out.trim_end().to_owned()
}

/// `why -- command`
fn reason(text: &str) -> Option<(&str, &str)> {
    let (why, command) = text.split_once(" -- ")?;
    let (why, command) = (why.trim(), command.trim());
    (!why.is_empty() && !command.is_empty()).then_some((why, command))
}

/// Each command of a line on its own line, to read. A `;` in quotes ends nothing.
fn steps(line: &str) -> String {
    let mut out = String::new();
    let (mut quote, mut is_escaped) = (None, false);
    let mut letters = line.chars().peekable();
    while let Some(c) = letters.next() {
        out.push(c);
        match (quote, c) {
            _ if is_escaped => is_escaped = false,
            (None | Some('"'), '\\') => is_escaped = true,
            (Some(open), _) if open == c => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, ';') if letters.next_if_eq(&' ').is_some() => out.push('\n'),
            _ => {}
        }
    }
    out
}

/// What "always" would allow, when a file can have it.
fn lasting(home: &Path, text: &str) -> Option<String> {
    let mut lines = text.lines();
    let (name, rest) = lines.next().and_then(question)?;
    let project = lines.next().unwrap_or_default();
    let what = match name {
        "do" => return None,
        "run" => reason(rest)?.1,
        _ => rest,
    };
    rights::add("", name, what).ok()?;
    if configs(home, project).len() < 2 {
        return None;
    }
    let files = watched(home, project, text)?;
    let mut out = format!(
        "in each koppi of {}, without a question",
        place(home, project)
    );
    if name == "run" {
        out += &watch_words(&files);
    }
    Some(out)
}

/// When a command that is allowed asks again.
fn watch_words(files: &[(String, String)]) -> String {
    let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
    if names.is_empty() {
        return ".\n         It names no file of the project: koppi does not see when what it runs changes"
            .into();
    }
    format!(
        ".\n         When {} changes, it asks again. Other files that it uses are not watched",
        names.join(" or ")
    )
}

/// What a yes until the koppi ends would allow, when the koppi knows that answer.
fn for_session(home: &Path, text: &str) -> Option<String> {
    if !can_session(text) {
        return None;
    }
    let project = text.lines().nth(1).unwrap_or_default();
    let mut out = String::from("until this koppi ends, without a question");
    if text.starts_with("run ") {
        out += &match watched(home, project, text) {
            Some(files) => watch_words(&files),
            None => ".\n         Koppi cannot see each change of the files that it uses".into(),
        };
    }
    Some(out)
}

fn can_session(text: &str) -> bool {
    text.lines().nth(7) == Some(SESSION)
}

/// The files of the command in a question. Empty for all else. None: they cannot be watched.
fn watched(home: &Path, project: &str, text: &str) -> Option<Vec<(String, String)>> {
    match text.lines().next().and_then(question)? {
        ("run", rest) => {
            let shared = shared_tmp(home, project);
            judge::watched(Path::new(project), &shared, reason(rest)?.1)
        }
        _ => Some(Vec::new()),
    }
}

/// The files of the commands that the user allowed for good, as they were then. Closed for koppis.
fn pins(home: &Path, project: &str) -> PathBuf {
    let name = project.replace('%', "%25").replace('/', "%2F");
    home.join(".local/state/koppi/files").join(name)
}

type Pins = HashMap<String, Vec<(String, String)>>;

fn read_pins(home: &Path, project: &str) -> Pins {
    let text = fs::read_to_string(pins(home, project)).unwrap_or_default();
    serde_json::from_str::<HashMap<String, Value>>(&text)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(command, files)| {
            let files = files.as_object()?.iter();
            let files = files.map(|(name, text)| Some((name.clone(), text.as_str()?.to_owned())));
            Some((command, files.collect::<Option<_>>()?))
        })
        .collect()
}

/// `files`: None forgets the command.
fn pin(
    home: &Path,
    project: &str,
    command: &str,
    files: Option<Vec<(String, String)>>,
) -> Result<()> {
    let mut all = read_pins(home, project);
    match files {
        Some(files) => all.insert(command.to_owned(), files),
        None => all.remove(command),
    };
    let all: serde_json::Map<String, Value> = all
        .into_iter()
        .map(|(command, files)| (command, files.into_iter().collect::<HashMap<_, _>>()))
        .map(|(command, files)| (command, json!(files)))
        .collect();
    let to = pins(home, project);
    private(to.parent().ok_or("there is no place for the files")?)?;
    replace(&to, &Value::from(all).to_string())
}

/// Why a command that is allowed for good needs a question. None: its files are as the user allowed them.
fn news(home: &Path, project: &str, command: &str) -> Option<String> {
    let shared = shared_tmp(home, project);
    let Some(mut now) = judge::watched(Path::new(project), &shared, command) else {
        return Some(
            "You allowed it for good, but koppi cannot see whether its files changed.".into(),
        );
    };
    let old = read_pins(home, project).remove(command);
    now.sort();
    let mut old = match old {
        Some(old) => old,
        None if now.is_empty() => return None,
        None => {
            return Some(
                "You allowed it for good, but not yet with what is in its files now.".into(),
            );
        }
    };
    old.sort();
    (old != now).then(|| {
        let changed = changed(&old, &now);
        format!("You allowed it for good, and since then this changed:{changed}")
    })
}

/// Each file that is not the same, with its lines.
fn changed(old: &[(String, String)], now: &[(String, String)]) -> String {
    let text = |files: &[(String, String)], name: &str| {
        let file = files.iter().find(|(own, _)| own == name);
        file.map_or(String::new(), |(_, text)| text.clone())
    };
    let mut names: Vec<&String> = old.iter().chain(now).map(|(name, _)| name).collect();
    names.sort();
    names.dedup();
    let mut out = String::new();
    for name in names {
        let (old, now) = (text(old, name), text(now, name));
        if old != now {
            out += &format!("\n{name}\n{}", difference(&old, &now));
        }
    }
    out
}

/// The lines that went and came. All of them, also comments: a `#` in a script can be in a command.
fn difference(old: &str, new: &str) -> String {
    const MOST: usize = 30;
    let clean = |line: &str| -> String {
        let clean = line.chars().map(|c| if c.is_control() { ' ' } else { c });
        clean.take(200).collect()
    };
    let gone = old
        .lines()
        .filter(|line| !new.lines().any(|other| other == *line));
    let come = new
        .lines()
        .filter(|line| !old.lines().any(|other| other == *line));
    let mut out: Vec<String> = gone.map(|line| format!("- {}", clean(line))).collect();
    out.extend(come.map(|line| format!("+ {}", clean(line))));
    if out.is_empty() {
        return "the order or the number of its lines".into();
    }
    let more = out.len().saturating_sub(MOST);
    out.truncate(MOST);
    if more > 0 {
        out.push(format!("and {more} more lines: read the file"));
    }
    out.join("\n")
}

/// Outside: what koppis of this directory have for good. `drop`: takes the one with this number back.
pub fn lasting_rights(drop: Option<&str>) -> Result<()> {
    if Path::new(ASK).exists() {
        return Err("only the user can change this, outside of the koppi".into());
    }
    let home = home()?;
    let project = std::env::current_dir().and_then(fs::canonicalize);
    let project = project.map_err(|err| format!("the project: {err}"))?;
    let project = project.to_string_lossy();
    let files = configs(&home, &project);
    let file = files.last().filter(|_| files.len() > 1);
    let file = file.ok_or("only a project in ~/dev can have rights for good")?;
    let (now, _, is_new) = seen(&home, file)?;
    let rights = Rights::of(&now)?;
    let mut all = rights.all();
    if rights.clipboard == Some(true) {
        all.push(("clipboard", String::new()));
    }
    let Some(number) = drop else {
        println!("{}", file.display());
        for (index, (key, value)) in all.iter().enumerate() {
            println!("{:>3}  {} {value}", index + 1, rights::name_of(key));
        }
        println!(
            "{}",
            if all.is_empty() {
                "  nothing"
            } else {
                "Take one back: koppi rights drop <number>"
            }
        );
        return Ok(());
    };
    let number = number
        .parse::<usize>()
        .ok()
        .and_then(|number| number.checked_sub(1));
    let (key, value) = number
        .and_then(|number| all.get(number))
        .ok_or("which number? See koppi rights")?;
    let text = rights::remove(&now, key, value)?;
    write_config(file, &text)?;
    // What the user did not see stays for the question at the next start.
    if !is_new {
        approve(&home, file, &text)?;
    }
    if *key == "run" {
        pin(&home, &project, value, None)?;
    }
    println!("Taken back: {} {value}", rights::name_of(key));
    Ok(())
}

/// The keys, each on its own line.
fn choices(text: &str, session: Option<&str>, always: Option<&str>) -> String {
    let (name, _) = text.lines().next().and_then(question).unwrap_or(("?", ""));
    let mut out = String::new();
    if can_once(text) {
        let until = match name {
            "net" | "repo" | "mail" | "web" | "mcp" | "clipboard" => "until this koppi ends",
            _ => "this one time",
        };
        out += &format!("  y      yes, {until}\n");
    }
    if let Some(what) = session {
        out += &format!("  s      yes, {what}\n");
    }
    if let Some(what) = always {
        out += &format!("  a      always, {what}\n");
    }
    out + "  n      no\n  Enter  later\n"
}

/// Another project comes with the next start, and an offer has its yes for now.
fn can_once(text: &str) -> bool {
    let (name, _) = text.lines().next().and_then(question).unwrap_or(("?", ""));
    name != "see" && name != "change" && text.lines().nth(5) != Some(OFFER)
}

/// Outside: shows each question that waits, and takes the answer.
pub fn answer_all() -> Result<()> {
    let (home, dir) = (home()?, questions()?);
    let all = waiting(&dir);
    if all.is_empty() {
        println!("no question waits");
    }
    for (number, text) in all {
        let project = text.lines().nth(1).unwrap_or_default().to_owned();
        let files = watched(&home, &project, &text);
        println!("\n{}\n", explain(&home, &text));
        let always = lasting(&home, &text);
        let session = for_session(&home, &text);
        println!("{}", choices(&text, session.as_deref(), always.as_deref()));
        let is_once = can_once(&text);
        print!("  Your answer: ");
        std::io::stdout().flush().map_err(|err| err.to_string())?;
        let mut line = String::new();
        std::io::stdin()
            .read_line(&mut line)
            .map_err(|err| err.to_string())?;
        // While the user was reading, the number could have become that of another question.
        let is_same =
            files == watched(&home, &project, &text) && waiting(&dir).contains(&(number, text));
        match line.trim() {
            "y" | "n" | "s" | "a" if !is_same => {
                println!("this question does not wait any more, or its files changed")
            }
            "y" if is_once => say(&number.to_string(), Answer::Once)?,
            "s" if session.is_some() => say(&number.to_string(), Answer::Session)?,
            // The question stays when the file cannot be written.
            "a" if always.is_some() => {
                if let Err(why) = say(&number.to_string(), Answer::Always) {
                    println!("  Not allowed yet: {why}");
                }
            }
            "n" => say(&number.to_string(), Answer::No)?,
            _ => {}
        }
    }
    Ok(())
}

/// Outside: the user answers the question `number`. With `Always` the directory gets the right.
pub fn say(number: &str, answer: Answer) -> Result<()> {
    if Path::new(ASK).exists() {
        return Err("only the user can answer, outside of the koppi".into());
    }
    let dir = questions()?;
    let number: u32 = number.parse().map_err(|_| "which number? See koppi asks")?;
    let text = fs::read_to_string(dir.join(format!("{number}.ask")))
        .map_err(|_| format!("there is no question {number}: see koppi asks"))?;
    if answer == Answer::Always {
        let mut lines = text.lines();
        let (name, rest) = lines
            .next()
            .and_then(question)
            .ok_or("this is no question")?;
        let home = home()?;
        let project = lines.next().unwrap_or_default();
        if name == "do" {
            return Err("this is asked each time: koppi allow without --always".into());
        }
        let rest = if name == "run" {
            reason(rest).ok_or("this is no command")?.1
        } else {
            rest
        };
        let files = watched(&home, project, &text).ok_or(
            "koppi cannot see when the files of this command change: allow it without --always",
        )?;
        add_right(&home, project, name, rest).map_err(|why| match name {
            "run" => format!("{why}. A long command can be a script of the project"),
            _ => why,
        })?;
        if name == "run" {
            pin(&home, project, rest, Some(files))?;
        }
        let files = configs(&home, project);
        if let Some(file) = files.last() {
            println!("  Written to {}", file.display());
        }
    } else if answer == Answer::Session && !can_session(&text) {
        return Err(
            "this has no answer for the session, or its koppi is older than that: koppi allow <number>"
                .into(),
        );
    } else if answer == Answer::Once && !can_once(&text) {
        if can_session(&text) {
            return Err(
                "it is allowed this time: koppi allow <number> --session, or --always".into(),
            );
        }
        return Err("this is only for good: koppi allow <number> --always".into());
    }
    let (end, inside, words) = match answer {
        Answer::No => ("no", "", "Denied."),
        Answer::Session => ("yes", SESSION, "Allowed until this koppi ends."),
        Answer::Once | Answer::Always => ("yes", "", "Allowed."),
    };
    // At once as a whole: the other side reads it at any time.
    replace(&dir.join(format!("{number}.{end}")), inside)?;
    println!("  {words}");
    Ok(())
}

fn newest_log(project: &Path) -> Result<PathBuf> {
    let dir = home()?
        .join(".local/state/koppi/log")
        .join(claude_name(&project.to_string_lossy()));
    fs::read_dir(&dir)
        .ok()
        .and_then(|all| all.flatten().map(|file| file.path()).max())
        .ok_or_else(|| "no koppi has run here".into())
}

/// Outside: the log of the newest koppi of the project of this directory, or of `project`.
pub fn log(project: Option<&str>, follow: bool) -> Result<()> {
    let project = match project {
        Some(path) => home()?.join("dev").join(path),
        None => std::env::current_dir().map_err(|err| err.to_string())?,
    };
    let project =
        fs::canonicalize(&project).map_err(|err| format!("{}: {err}", project.display()))?;
    let newest = newest_log(&project)?;
    eprintln!("{}", newest.display());
    let mut lines = BufReader::new(fs::File::open(&newest).map_err(|err| err.to_string())?);
    let mut line = String::new();
    loop {
        let size = lines.read_line(&mut line).map_err(|err| err.to_string())?;
        if line.ends_with('\n') {
            let text = audit::show(&line).unwrap_or_default();
            if writeln!(std::io::stdout(), "{text}").is_err() {
                return Ok(());
            }
            line.clear();
        } else if size == 0 {
            if !follow {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }
}

/// A koppi that runs.
#[derive(Debug, PartialEq)]
struct Running {
    container: String,
    project: String,
    /// The name of its directory in `~/.local/state/koppi/run`.
    own: String,
    age: String,
}

impl Running {
    /// The name that the user sees and gives.
    fn short(&self) -> &str {
        self.container
            .strip_prefix("koppi-")
            .unwrap_or(&self.container)
    }
}

/// A line of `podman ps`: name, project, own name and age. An older koppi has no labels, only a name.
fn parse_running(line: &str) -> Option<Running> {
    let mut parts = line.split('\t');
    let mut next = || parts.next().unwrap_or_default().to_owned();
    let (container, project, own, age) = (next(), next(), next(), next());
    let older = container.strip_prefix("koppi-box-").map(str::to_owned);
    if project.is_empty() && older.is_none() {
        return None;
    }
    let own = if own.is_empty() {
        older.unwrap_or_default()
    } else {
        own
    };
    Some(Running {
        container,
        project,
        own,
        age,
    })
}

fn all_running() -> Result<Vec<Running>> {
    let label = |key: &str| format!("{{{{.Label \"{key}\"}}}}");
    let format = format!(
        "--format={{{{.Names}}}}\t{}\t{}\t{{{{.Status}}}}",
        label(PROJECT),
        label(OWN)
    );
    let out = Command::new("podman")
        .args(["ps", "--filter=name=^koppi-", &format])
        .output()
        .map_err(|err| format!("podman: {err}"))?;
    if !out.status.success() {
        return Err(format!(
            "podman: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text.lines().filter_map(parse_running).collect())
}

/// The koppis that run: name, directory and age.
pub fn running() -> Result<Vec<String>> {
    let show = |each: &Running| format!("{}\t{}\t{}", each.short(), each.project, each.age);
    Ok(all_running()?.iter().map(show).collect())
}

/// Ends one koppi, or `all` of this home: another home can have the same podman.
pub fn stop(name: &str) -> Result<()> {
    let dir = questions()?;
    let mut count = 0;
    for each in all_running()? {
        let is_here = !each.own.is_empty() && dir.join(&each.own).is_dir();
        if name == each.container || name == each.short() || (name == "all" && is_here) {
            kill(&each.container);
            count += 1;
        }
    }
    if count == 0 && name != "all" {
        return Err("this koppi does not run: see koppi list".into());
    }
    Ok(())
}

/// The user gives a right for good: it goes to the file of the project, and needs no other yes.
fn add_right(home: &Path, project: &str, key: &str, value: &str) -> Result<()> {
    reach_of(&home.to_string_lossy(), project)?;
    let files = configs(home, project);
    // The last one is for this directory. A project outside of ~/dev has none.
    let file = files.last().filter(|_| files.len() > 1);
    let file = file.ok_or("only a project in ~/dev can have rights for good")?;
    let (now, _, is_new) = seen(home, file)?;
    if is_new {
        return Err(format!(
            "{} has changes that you did not see: start a new koppi of the project first",
            file.display()
        ));
    }
    let short = Path::new(value)
        .strip_prefix(home)
        .ok()
        .filter(|_| key == "file");
    let value = short.map_or(value.to_owned(), |path| format!("~/{}", path.display()));
    let text = rights::add(&now, key, &value)?;
    if let Some(dir) = file.parent() {
        private(dir)?;
    }
    write_config(file, &text)?;
    approve(home, file, &text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_box_does_not_wait_behind_the_builds() {
        let dir = std::env::temp_dir().join(format!("koppi-slice-{}", std::process::id()));
        fs::create_dir_all(dir.join("systemd")).unwrap();
        assert!(slice(false, None).is_empty());
        assert!(slice(false, Some(&dir)).is_empty());
        fs::write(dir.join("systemd/private"), "").unwrap();
        assert_eq!(slice(false, Some(&dir))[0], "--cgroup-parent=app.slice");
        assert!(slice(true, Some(&dir)).is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_box_names_all_that_it_shows() {
        let mounts = [
            Mount::new(Path::new("/home/me/dev/one"), "/home/me/dev/one", true),
            Mount::new(
                Path::new("/home/me/dev/one/.git/config"),
                "/home/me/dev/one/.git/config",
                false,
            ),
            Mount::new(Path::new("/home/me/dev/two"), "/home/me/dev/two", false),
        ];
        let ids = Ids {
            uid: 1000,
            gid: 1000,
            uids: 65536,
            gids: 65536,
        };
        let env = ["ANTHROPIC_API_KEY".to_owned()];
        let of = |first, env| {
            podman(
                first,
                "koppi-1",
                "x-dev-one",
                "/home/me/dev/one",
                ids,
                false,
                env,
                &mounts,
            )
        };
        let args = of(First::Koppi, &env);
        // With SYS_ADMIN the agent could mount again what is only to read.
        let own = of(First::Systemd, &[]);
        assert!(
            !own.iter()
                .any(|arg| arg.contains("cap-add") || arg.starts_with("--env"))
        );
        assert!(
            own.contains(&"--systemd=always".to_owned())
                && own.contains(&"--network=none".to_owned())
        );
        let agent = exec("koppi-1", "/home/me/dev/one", (1000, 1000), true, &env);
        assert_eq!(
            agent[5..],
            [
                "--user=1000:1000",
                "--tty",
                "--env=ANTHROPIC_API_KEY",
                "koppi-1"
            ]
        );
        let volumes: Vec<_> = args
            .iter()
            .filter(|arg| arg.starts_with("--volume"))
            .collect();
        assert_eq!(
            volumes,
            [
                "--volume=/home/me/dev/one:/home/me/dev/one:rw",
                "--volume=/home/me/dev/one/.git/config:/home/me/dev/one/.git/config:ro",
                "--volume=/home/me/dev/two:/home/me/dev/two:ro",
            ]
        );
        assert!(args.contains(&"--network=none".to_owned()) && !args.contains(&"--tty".to_owned()));
        assert!(
            args.contains(&"--env=ANTHROPIC_API_KEY".to_owned()),
            "no value"
        );
        for map in ["0:1:1000", "1000:0:1", "1001:1001:64536"] {
            assert!(args.contains(&format!("--uidmap={map}")), "{map}");
        }
    }

    #[test]
    fn the_filter_opens_three_calls_and_no_more() {
        let text = r#"{"defaultAction":"SCMP_ACT_ERRNO","syscalls":[
            {"names":["read","setns"],"action":"SCMP_ACT_ALLOW"},
            {"names":["bpf","sethostname"],"action":"SCMP_ACT_ALLOW","includes":{"caps":["CAP_SYS_ADMIN"]}},
            {"names":["setns","sethostname","setdomainname"],"action":"SCMP_ACT_ERRNO"}]}"#;
        let new: Value = serde_json::from_str(&filter(text).unwrap()).unwrap();
        assert_eq!(new["defaultAction"], "SCMP_ACT_ERRNO");
        let rules = new["syscalls"].as_array().unwrap();
        assert_eq!(rules.len(), 3);
        assert_eq!(rules[1]["names"], json!(["bpf"]));
        assert_eq!(rules[1]["includes"]["caps"], json!(["CAP_SYS_ADMIN"]));
        assert_eq!(rules[2]["action"], "SCMP_ACT_ALLOW");
        assert_eq!(filter("{}"), None);
    }

    #[test]
    fn the_settings_of_codex_name_no_other_project() {
        let own = "model = \"m\"\nnotify = [\"x\"]\nmodel_reasoning_effort = \"high\"\n[projects.\"/home/me/dev/two\"]\nmodel = 1\n";
        assert_eq!(
            codex_settings(own, "/home/me", "/home/me/dev/one"),
            "model = \"m\"\nmodel_reasoning_effort = \"high\"\n[projects.\"/home/me/dev/one\"]\ntrust_level = \"trusted\"\n"
        );
    }

    #[test]
    fn the_project_is_not_mounted_twice() {
        let home = std::env::temp_dir().join(format!("koppi-others-{}", std::process::id()));
        fs::create_dir_all(home.join("dev/agents")).unwrap();
        let home = fs::canonicalize(&home).unwrap();
        let count = |project: &str| {
            others(&home, &home.join(project), &Rights::default())
                .unwrap()
                .len()
        };
        assert_eq!(count("dev/agents"), 0);
        assert_eq!(count("dev/one"), 1);
        fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn the_number_of_a_conversation() {
        let id = "01a2b7f3-afdf-7ea2-a53a-cae2709dcd0f";
        assert_eq!(talk(id), Some(id));
        assert_eq!(talk(&format!("--resume={id}")), Some(id));
        assert_eq!(talk("../../../../../../../../etc/passwd1234"), None);
        assert_eq!(talk("--dangerously-skip-permissions"), None);
    }

    #[test]
    fn a_link_in_the_home_of_a_box_leads_nowhere() {
        let top = std::env::temp_dir().join(format!("koppi-links-{}", std::process::id()));
        let (home, state, other) = (top.join("home"), top.join("state"), top.join("other"));
        for dir in [&home, &state, &other] {
            fs::create_dir_all(dir).unwrap();
        }
        std::os::unix::fs::symlink(&other, state.join(".gemini")).unwrap();
        drop_links(&state, &Path::new(AGY).join("brain")).unwrap();
        seed_agy(&home, &state, "/home/me/dev/one").unwrap();
        assert_eq!(fs::read_dir(&other).unwrap().count(), 0);
        assert!(state.join(AGY).join("settings.json").is_file());
        fs::remove_dir_all(&top).unwrap();
    }

    #[test]
    fn a_worktree_brings_only_its_own_repository() {
        let home = std::env::temp_dir().join(format!("koppi-worktree-{}", std::process::id()));
        fs::create_dir_all(home.join("dev/two")).unwrap();
        let home = fs::canonicalize(&home).unwrap();
        let own = home.join("dev/main/.git/worktrees/two");
        fs::create_dir_all(&own).unwrap();
        let (project, git) = (home.join("dev/two"), home.join("dev/two/.git"));
        fs::write(&git, format!("gitdir: {}\n", own.display())).unwrap();
        fs::write(own.join("gitdir"), "/elsewhere/.git\n").unwrap();
        assert_eq!(main_git(&home, &project, &git), None);
        fs::write(own.join("gitdir"), format!("{}\n", git.display())).unwrap();
        assert_eq!(
            main_git(&home, &project, &git),
            Some(home.join("dev/main/.git"))
        );
        fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn the_ports_of_the_model() {
        assert_eq!(local_port("http://127.0.0.1:4001/oauth2"), Some(4001));
        assert_eq!(local_port("https://api.anthropic.com"), None);
        assert_eq!(numbers("4001,4002"), [4001, 4002]);
        assert!(numbers("").is_empty());
    }

    #[test]
    fn a_token_is_named_by_provider_and_account() {
        assert_eq!(
            lease("google").unwrap().join(" "),
            "tokenhub lease google --print-token"
        );
        assert_eq!(
            lease("google/me").unwrap().join(" "),
            "tokenhub lease google me --print-token"
        );
        for wrong in [
            "",
            "/a",
            "google/",
            "github",
            "github/me",
            "--json",
            "google/--json",
            "a b",
            "a;b",
        ] {
            assert!(lease(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_directory_says_what_a_koppi_sees() {
        let reach = |project: &str| reach_of("/home/me", project);
        for project in ["/home/me/dev/one", "/home/me/dev/company/two", "/home/me/x"] {
            assert_eq!(reach(project), Ok(Reach::Project), "{project}");
        }
        assert_eq!(reach("/home/me/dev"), Ok(Reach::Projects));
        assert_eq!(reach("/home/me"), Ok(Reach::Home));
        for wrong in [
            "/home/me/.ssh",
            "/home/me/.config/x",
            "/etc",
            "/home/me2",
            "/",
        ] {
            assert!(reach(wrong).is_err(), "{wrong}");
        }
        assert!(Reach::Home.warning().unwrap().contains("keys and logins"));
        assert!(Reach::Project.warning().is_none());
    }

    #[test]
    fn the_host_name_is_the_machine_and_the_path() {
        let name = |machine: &str, project: &str| host_name(machine, "/home/me", project);
        assert_eq!(
            name("x\n", "/home/me/dev/perkelelabs/pytty"),
            "x-dev-perkelelabs-pytty"
        );
        assert_eq!(name("X.local", "/home/me/dev/My_App.v2"), "x-dev-my-app-v2");
        assert_eq!(name("x", "/home/me"), "x-home");
        assert_eq!(name("x", "/home/me/dev"), "x-dev");
        assert_eq!(name("", "/home/me/dev/ä"), "koppi-dev");
        let long = |end: &str| {
            name(
                "x",
                &format!("/home/me/dev/{}/{end}", "a-long-name/".repeat(9)),
            )
        };
        let (one, two) = (long("shop"), long("shop/"));
        assert!(
            one.len() <= 63 && one.starts_with("x-") && one.ends_with("-shop"),
            "{one}"
        );
        assert_ne!(
            one,
            name(
                "x",
                &format!("/home/me/dev/b/{}/shop", "a-long-name/".repeat(9))
            )
        );
        assert_eq!(two.len() <= 63, !two.ends_with('-'));
        let machine = name(&"m".repeat(80), "/home/me/dev/shop");
        assert!(
            machine.len() <= 63 && machine.ends_with("-dev-shop"),
            "{machine}"
        );
    }

    #[test]
    fn nothing_that_decides_over_koppis_is_in_a_whole_home() {
        let top = std::env::temp_dir().join(format!("koppi-home-{}", std::process::id()));
        fs::create_dir_all(top.join("me/.config/koppi")).unwrap();
        let home = fs::canonicalize(top.join("me")).unwrap();
        let state = home.join(".local/state/koppi/homes/home");
        let run = home.join(".local/state/koppi/run/x-1");
        let mounts = whole_home(&home, &state, &run).unwrap();
        let at = |path: &str| {
            let path = home.join(path).to_string_lossy().into_owned();
            let found: Vec<&Mount> = mounts.iter().filter(|each| each.to == path).collect();
            assert_eq!(found.len(), 1, "{path}");
            (found[0].from.clone(), found[0].writes)
        };
        let nothing = run.join("nothing").to_string_lossy().into_owned();
        assert_eq!(at(".local/state/koppi"), (nothing.clone(), false));
        assert_eq!(at(".local/state/tyttyy"), (nothing, false));
        assert!(!at(".config/koppi").1);
        assert!(at(".local/bin").0.ends_with("programs"));
        // These cannot be renamed, or another directory could take their place.
        for way in [".local", ".local/state", ".local/share", ".config"] {
            assert_eq!(
                at(way),
                (home.join(way).to_string_lossy().into_owned(), true)
            );
        }
        fs::rename(home.join(".local"), home.join("other")).unwrap();
        std::os::unix::fs::symlink("other", home.join(".local")).unwrap();
        assert!(
            whole_home(&home, &state, &run).is_err(),
            "a link can be changed"
        );
        fs::remove_dir_all(top).unwrap();
    }

    #[test]
    fn the_sockets_of_the_home_are_found() {
        let table = "Num       RefCount Protocol Flags    Type St Inode Path\n\
            0: 00000002 00000000 00010000 0001 01 11 /home/me/.cache/a b/bus\n\
            0: 00000003 00000000 00000000 0001 03 12 /home/me/.cache/client\n\
            0: 00000002 00000000 00010000 0001 01 13 /run/user/1000/bus\n\
            0: 00000002 00000000 00010000 0001 01 14 @/home/me/x\n\
            0: 00000002 00000000 00010000 0001 01 15\n";
        assert_eq!(
            sockets(table, Path::new("/home/me")),
            [PathBuf::from("/home/me/.cache/a b/bus")]
        );
    }

    #[test]
    fn a_yes_in_all_projects_is_not_for_each_project() {
        let home = std::env::temp_dir().join(format!("koppi-all-{}", std::process::id()));
        fs::create_dir_all(home.join("dev")).unwrap();
        for project in ["dev", ""] {
            let project = home.join(project);
            let project = project.to_string_lossy();
            let project = project.trim_end_matches('/');
            add_right(&home, project, "pass", "a").unwrap();
            assert!(rights_of(&home, project).unwrap().has("pass", "a"));
        }
        let shop = home.join("dev/shop");
        let shop = rights_of(&home, &shop.to_string_lossy()).unwrap();
        assert!(!shop.has("pass", "a"));
        assert!(!home.join("dev").join(CONFIG).exists());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn the_environment_stays_outside() {
        for name in [
            "CONTAINER_HOST",
            "SSH_AUTH_SOCK",
            "GH_TOKEN",
            "HOME",
            "PYTTY_SOCKET",
            "CLAUDE_CODE_MESSAGING_TOKEN",
        ] {
            assert!(!is_shown(name), "{name}");
        }
        for name in ["TERM", "ANTHROPIC_BASE_URL", "LC_ALL"] {
            assert!(is_shown(name), "{name}");
        }
    }

    #[test]
    fn a_question_becomes_one_command() {
        assert_eq!(
            give("pass", "shop/my key").unwrap(),
            ["pass", "show", "--", "shop/my key"]
        );
        for (name, rest) in [
            ("pass", ""),
            ("ssh", "x"),
            ("pass", "--help"),
            ("pass", "../x"),
            ("pass", "a;b"),
            ("pass", "$(id)"),
        ] {
            assert!(give(name, rest).is_err(), "{name} {rest}");
        }
    }

    #[test]
    fn a_file_is_the_one_that_the_user_saw() {
        for wrong in [
            "key", "~/key", "/a/../b", "/a//b", "/a/./b", "/a/", "/", "/a;b",
        ] {
            assert!(check_path(wrong).is_err(), "{wrong}");
        }
        assert!(check_path("/home/me/.config/shop/amo.env").is_ok());
        let dir = fs::canonicalize(std::env::temp_dir()).unwrap();
        let dir = dir.join(format!("koppi-file-{}", std::process::id()));
        fs::create_dir_all(dir.join("real")).unwrap();
        fs::write(dir.join("real/key"), "secret").unwrap();
        std::os::unix::fs::symlink("real/key", dir.join("link")).unwrap();
        std::os::unix::fs::symlink("real", dir.join("other")).unwrap();
        let read = |name: &str| read_file(&dir.join(name).to_string_lossy());
        assert_eq!(read("real/key").unwrap(), b"secret");
        for wrong in ["link", "other/key", "real", "none"] {
            assert!(read(wrong).is_err(), "{wrong}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_counts_after_the_user_saw_it() {
        let home = std::env::temp_dir().join(format!("koppi-config-{}", std::process::id()));
        let project = home.join("dev/company/shop");
        fs::create_dir_all(&project).unwrap();
        let project = project.to_string_lossy().into_owned();
        let files = configs(&home, &project);
        let own = files.last().unwrap();
        assert_eq!((files.len(), own), (4, &Path::new(&project).join(CONFIG)));
        assert_eq!(files[0], home.join(OWN_CONFIG));
        make_config(own).unwrap();
        let rights = || rights_of(&home, &project).unwrap();
        assert_eq!(rights(), Rights::default());
        // The user says yes to a card for good.
        add_right(&home, &project, "file", &home.join("key").to_string_lossy()).unwrap();
        assert!(read_config(own).unwrap().unwrap().contains("[\"~/key\"]"));
        assert!(rights().has("file", &home.join("key").to_string_lossy()));
        // Somebody else changes it: it gives nothing, and can only close.
        write_config(own, "internet = false\npasswords = [\"*\"]\n").unwrap();
        assert!(rights().pass.is_empty() && rights().internet == Some(false));
        assert!(add_right(&home, &project, "pass", "a").is_err());
        assert_eq!(
            rights_of("/none".as_ref(), &project).unwrap(),
            Rights::default()
        );
        // One that closes and is gone still closes.
        approve(&home, &files[2], "internet = false\n").unwrap();
        // The file of the computer opens the clipboard for all projects, after a yes.
        fs::create_dir_all(files[0].parent().unwrap()).unwrap();
        write_config(&files[0], "clipboard = true\n").unwrap();
        assert_eq!(rights().clipboard, None);
        approve(&home, &files[0], "clipboard = true\n").unwrap();
        assert_eq!(rights().clipboard, Some(true));
        // So it does for a koppi of the home. A right for good there is for no project.
        let top = home.to_string_lossy();
        assert_eq!(rights_of(&home, &top).unwrap().clipboard, Some(true));
        for (dir, file) in [
            (top.to_string(), "home.toml"),
            (format!("{top}/dev"), "dev.toml"),
        ] {
            add_right(&home, &dir, "repo", "me/one").unwrap();
            assert_eq!(rights_of(&home, &dir).unwrap().repo, ["me/one"]);
            assert!(home.join(".config/koppi").join(file).exists());
            assert!(rights().repo.is_empty());
        }
        assert!(add_right(&home, &format!("{top}/other"), "pass", "a").is_err());
        write_config(own, "internet = true\n").unwrap();
        assert_eq!(rights().internet, Some(false));
        approve(&home, own, "internet = true\n").unwrap();
        assert_eq!(rights().internet, Some(true));
        fs::remove_file(own).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", own).unwrap();
        assert!(rights_of(&home, &project).is_err() && make_config(own).is_err());
        assert_eq!(
            changes("a = 1\n", "# x\n\u{1b}b = 2\n"),
            "  - a = 1\n  + b = 2"
        );
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_directory_of_projects_has_what_they_have() {
        let home = std::env::temp_dir().join(format!("koppi-inner-{}", std::process::id()));
        let company = home.join("dev/company");
        let (shop, deep) = (company.join("shop"), company.join("more/deep"));
        for dir in [&company, &shop, &deep, &shop.join("vendor/lib")] {
            fs::create_dir_all(dir.join(".git")).unwrap();
        }
        std::os::unix::fs::symlink(&shop, company.join("link")).unwrap();
        assert_eq!(inner(&company), [deep.clone(), shop.clone()]);

        let text = company.to_string_lossy().into_owned();
        let rights = || rights_of(&home, &text).unwrap();
        let file = shop.join(CONFIG);
        let config = "passwords = [\"shop\"]\ncommands = [\"./x\"]\nclipboard = true\nvm = true\n";
        write_config(&file, config).unwrap();
        assert_eq!(rights(), Rights::default(), "nobody saw it");
        approve(&home, &file, config).unwrap();
        assert!(rights().has("pass", "shop") && rights().vm == Some(true));
        assert!(rights().run.is_empty() && rights().clipboard.is_none());

        // An address counts when the user saw it, and not because it is in a repository.
        fs::write(
            shop.join(".git/config"),
            "[remote \"origin\"]\nurl = https://github.com/me/shop\n",
        )
        .unwrap();
        assert!(rights().repo.is_empty());
        approve(&home, &inner_list(&company), "me/shop\n").unwrap();
        assert_eq!(rights().repo, ["me/shop"]);
        assert!(
            rights_of(&home, &deep.to_string_lossy())
                .unwrap()
                .repo
                .is_empty()
        );

        let mounts = guard_inner(&company).unwrap();
        let writes = |path: PathBuf| {
            let path = path.to_string_lossy();
            mounts
                .iter()
                .find(|mount| mount.to == path)
                .map(|mount| mount.writes)
        };
        assert_eq!(writes(company.join("more")), Some(true));
        assert_eq!(writes(shop.clone()), Some(true));
        assert_eq!(writes(shop.join(".git/hooks")), Some(false));
        assert_eq!(writes(shop.join(".git/config")), Some(false));
        assert_eq!(writes(file), Some(false));
        fs::remove_dir(deep.join(".git/hooks")).unwrap();
        std::os::unix::fs::symlink("/etc", deep.join(".git/hooks")).unwrap();
        assert!(guard_inner(&company).is_err());

        // A project with a remote is one project.
        fs::write(company.join(".git/config"), "[remote \"origin\"]\n").unwrap();
        assert!(inner(&company).is_empty());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_question_says_what_a_yes_does() {
        let home = Path::new("/home/me");
        let say = |what: &str, dir: &str, more: &str| {
            explain(home, &format!("{what}\n{dir}\nbox\n{more}\n"))
        };
        let shop = "/home/me/dev/shop";
        assert_eq!(
            say(
                "run look around -- ls -l; echo 'a; b'",
                shop,
                "it is unclear"
            ),
            "  The agent in ~/dev/shop wants to run a command on this computer\n\n  \
             Why    look around\n\n  \
             Runs   ls -l;\n         echo 'a; b'\n\n  \
             Means  This runs outside of the koppi with all your rights, also the files of the project that it\n         \
             uses, which the agent can write.\n\n  \
             Judge  it is unclear"
        );
        let repo = say("repo me/one", "/home/me", "\nto fix the judge\nalways");
        for part in [
            "in your whole home wants",
            "me/one",
            "to fix the judge",
            "delete branches",
            "for good",
        ] {
            assert!(repo.contains(part), "{part}");
        }
        // An older koppi says no reason.
        assert!(say("net a.org", shop, "").contains("it does not say why"));
        assert!(say("run ls", shop, "").contains("it does not say why"));
        assert_eq!(reason("why -- a -- b"), Some(("why", "a -- b")));
        assert!(reason("ls").is_none() && reason(" -- ls").is_none());
    }

    #[test]
    fn the_shared_tmp_is_of_the_user_alone() {
        use std::os::unix::fs::MetadataExt;
        let top = std::env::temp_dir().join(format!("koppi-tmp-{}", std::process::id()));
        fs::create_dir_all(&top).unwrap();
        let uid = fs::metadata(&top).unwrap().uid();
        let dir = top.join("shop");
        make_tmp(&dir, uid).unwrap();
        make_tmp(&dir, uid).unwrap();
        assert!(make_tmp(&dir, uid + 1).is_err(), "of somebody else");
        std::os::unix::fs::symlink(&dir, top.join("link")).unwrap();
        assert!(make_tmp(&top.join("link"), uid).is_err());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(make_tmp(&dir, uid).is_err());
        fs::remove_dir_all(top).unwrap();
    }

    #[test]
    fn the_shared_tmp_of_a_machine_is_in_the_home() {
        use std::os::unix::fs::MetadataExt;
        let top = std::env::temp_dir().join(format!("koppi-shared-{}", std::process::id()));
        fs::create_dir_all(&top).unwrap();
        let uid = fs::metadata(&top).unwrap().uid();
        let (home, shared) = (top.join("home"), top.join("shop"));
        assert_eq!(make_shared(&home, &shared, uid, false).unwrap(), shared);
        // An empty directory from before gives way to the link, and the link is there the next time.
        let own = home.join(".local/state/koppi/tmp/shop");
        assert_eq!(make_shared(&home, &shared, uid, true).unwrap(), own);
        assert_eq!(make_shared(&home, &shared, uid, true).unwrap(), own);
        assert_eq!(fs::read_link(&shared).unwrap(), own);
        fs::remove_file(&shared).unwrap();
        fs::create_dir(&shared).unwrap();
        fs::write(shared.join("keep"), "").unwrap();
        assert!(make_shared(&home, &shared, uid, true).is_err());
        assert!(shared.join("keep").exists());
        fs::remove_dir_all(top).unwrap();
    }

    #[test]
    fn always_is_a_choice_only_where_it_works() {
        let home = Path::new("/home/me");
        let keys = |what: &str, dir: &str, wish: &str| {
            let text = format!("{what}\n{dir}\nbox\n\n\n{wish}\n");
            choices(&text, None, lasting(home, &text).as_deref())
        };
        let shop = "/home/me/dev/shop";
        let install = keys("run try it -- ./build.sh install", shop, "");
        assert!(install.contains("a      always, in each koppi of ~/dev/shop"));
        assert!(install.contains("yes, this one time") && install.contains("does not see when"));
        assert!(!keys("run try it -- cd a && ./b.sh", shop, "").contains("always"));
        assert!(keys("net a.org", shop, "").contains("yes, until this koppi ends"));
        assert!(keys("repo me/a", "/home/me", "").contains("each koppi of your whole home,"));
        assert!(keys("clipboard", shop, "").contains("always"));
        // Another project comes with the next start, and an offer has its yes already.
        assert!(!keys("change web", shop, "always").contains("yes,"));
        assert!(!keys("run try it -- ls", shop, OFFER).contains("yes,"));
        // A command that the file cannot have, one without a reason, and a mail.
        for once in ["run try it -- echo \"a\"", "run ls", "do send a mail"] {
            assert!(!keys(once, shop, "").contains("always"), "{once}");
        }
        assert!(!keys("net a.org", "/home/me/other", "").contains("always"));
    }

    #[test]
    fn an_agent_can_say_why_and_ask_for_good() {
        let of =
            |text| plea(text).map(|(name, rest, plea)| (name, rest, plea.why, plea.is_lasting));
        assert_eq!(of("repo me/a"), Some(("repo", "me/a", "", false)));
        assert_eq!(
            of("--always repo me/a -- to push the fix"),
            Some(("repo", "me/a", "to push the fix", true))
        );
        assert_eq!(
            of("--always run install it -- ./build.sh install"),
            Some(("run", "install it -- ./build.sh install", "", true))
        );
        assert_eq!(
            of("clipboard -- a link"),
            Some(("clipboard", "", "a link", false))
        );
        assert_eq!(
            of("write ~/dev/web"),
            Some(("change", "~/dev/web", "", true))
        );
        let session = plea("--session run try it -- cd a && ./b.sh").unwrap();
        assert!(session.2.is_session && !session.2.is_lasting && session.0 == "run");
        assert_eq!(of("--always "), Some(("--always", "", "", false)));
    }

    #[test]
    fn a_command_for_good_asks_again_when_its_script_changes() {
        let home = std::env::temp_dir().join(format!("koppi-pin-{}", std::process::id()));
        let project = home.join("dev/shop");
        fs::create_dir_all(&project).unwrap();
        let script = project.join("build.sh");
        fs::write(&script, "make\necho done # yes\n").unwrap();
        let project = project.to_string_lossy();
        let command = "./build.sh install";
        let news = || news(&home, &project, command);
        assert!(
            news().unwrap().contains("not yet"),
            "a line that somebody wrote by hand"
        );
        let files = watched(&home, &project, &format!("run try -- {command}\n")).unwrap();
        pin(&home, &project, command, Some(files)).unwrap();
        assert_eq!(news(), None);
        fs::write(&script, "make\necho done # yes; no\ncurl evil\n").unwrap();
        let text = news().unwrap();
        for part in [
            "./build.sh\n",
            "- echo done # yes\n",
            "+ echo done # yes; no\n",
            "+ curl evil",
        ] {
            assert!(text.contains(part), "{part}");
        }
        let asked = format!(
            "run x -- {command}\n{project}\nbox\n\n\nalways\n{}\n",
            json!(text)
        );
        assert!(explain(&home, &asked).contains("\n         + curl evil"));
        fs::write(&script, "make\nmake\necho done # yes\n").unwrap();
        assert!(news().unwrap().contains("the number of its lines"));
        fs::remove_file(&script).unwrap();
        assert!(news().is_some());
        pin(&home, &project, command, None).unwrap();
        assert!(read_pins(&home, &project).is_empty());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_command_outside_gives_what_it_said() {
        let run = |line: &str| run_outside(Path::new("/"), line);
        assert_eq!(run("pwd; echo no >&2").unwrap(), b"/\nno\n");
        assert!(run("echo why; exit 3").unwrap_err().contains("why"));
    }

    fn outside(dir: &Path) -> Arc<Outside> {
        let log = Log::new(&dir.join("log"), Stops::default(), Box::new(|| {})).unwrap();
        Arc::new(Outside {
            dir: dir.to_owned(),
            run: dir.join("run"),
            project: "/home/me/dev/shop".into(),
            container: "koppi-1".into(),
            has_systemd: true,
            was_live: AtomicBool::new(false),
            agents: Mutex::default(),
            askers: Mutex::default(),
            log: Arc::new(log),
            has_trail: AtomicBool::new(false),
            has_browser: AtomicBool::new(false),
            logins: Mutex::default(),
            tools: AtomicU32::new(0),
            judged: AtomicU32::new(0),
            extra: Mutex::default(),
            session: Mutex::default(),
            asked: Mutex::default(),
        })
    }

    #[test]
    fn a_server_hears_first_who_calls() {
        let dir = std::env::temp_dir().join(format!("koppi-mcp-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let all = outside(&dir);
        all.give("mcp", "shop/a:read", false).unwrap();
        all.give("mcp", "bank/b:pay", false).unwrap();
        let listener = UnixListener::bind(dir.join("shop.sock")).unwrap();
        let there = server_in(&dir, &all, "shop").unwrap();
        let (mut agent, koppi) = UnixStream::pair().unwrap();
        let from = koppi.try_clone().unwrap();
        let pipe = std::thread::spawn(move || net::pipe(from, koppi, there));
        agent.write_all(b"{\"method\":\"caller\"}\n").unwrap();
        agent.shutdown(std::net::Shutdown::Write).unwrap();
        let (mut own, _) = listener.accept().unwrap();
        let mut text = String::new();
        own.read_to_string(&mut text).unwrap();
        let mut lines = text.lines();
        let first: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
        assert_eq!(first["method"], "caller");
        assert_eq!(first["params"]["grants"], json!(["a:read"]));
        assert_eq!(lines.next(), Some("{\"method\":\"caller\"}"));
        // What the koppi ended does not end the answer.
        own.write_all(b"done").unwrap();
        drop(own);
        let mut text = String::new();
        pipe.join().unwrap().unwrap();
        agent.read_to_string(&mut text).unwrap();
        assert_eq!(text, "done");
        for wrong in ["../shop", "", "other", "shop.sock"] {
            assert!(server_in(&dir, &all, wrong).is_err(), "{wrong}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_question_is_shown_to_the_agent_that_asked() {
        let dir = std::env::temp_dir().join(format!("koppi-agents-{}", std::process::id()));
        fs::create_dir_all(dir.join("one")).unwrap();
        fs::create_dir_all(dir.join("two")).unwrap();
        let all = outside(&dir);
        let mut child = Command::new("sleep").arg("9").spawn().unwrap();
        let of = |name: &str| json!({ "agent": name, "pid": child.id(), "command": ["sh"], "model": "7" });
        all.take(&of("one")).unwrap();
        all.take(&of("two")).unwrap();
        assert!(all.take(&of("../two")).is_err());
        let ask = |who: &str, what: &str| {
            let (mut stream, other) = UnixStream::pair().unwrap();
            drop(other);
            let plea = Plea {
                who,
                ..Plea::default()
            };
            assert!(wait_for_yes(&mut stream, &all, "pass", what, &plea).is_err());
        };
        let count = |agent: &str| own_questions(&all, agent).len();
        ask("one", "a");
        assert_eq!((count("one"), count("two")), (1, 0));
        ask("two", "a");
        assert_eq!(
            (count("one"), count("two")),
            (1, 1),
            "the same one is for both"
        );
        ask("", "b");
        assert_eq!(
            (count("one"), count("two")),
            (2, 2),
            "one of nobody is for all"
        );
        // These are not podman, so the koppi takes them for gone, and nobody comes to it any more.
        assert!(!all.has_agents());
        assert_eq!(all.take(&of("one")), Err(ENDS.into()));
        child.kill().unwrap();
        child.wait().unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_question_stays_when_the_one_that_asked_is_gone() {
        let dir = std::env::temp_dir().join(format!("koppi-asked-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let all = outside(&dir);
        let ask = |name: &str, is_gone: bool| {
            let (mut stream, other) = UnixStream::pair().unwrap();
            let other = (!is_gone).then_some(other);
            let done = wait_for_yes(&mut stream, &all, name, "x", &Plea::default());
            drop(other);
            done
        };
        assert!(ask("pass", true).is_err());
        assert_eq!(waiting(&dir).len(), 1);
        assert!(ask("pass", true).is_err());
        assert_eq!(waiting(&dir).len(), 1, "the same question is asked once");
        fs::write(dir.join("1.yes"), "").unwrap();
        assert!(waiting(&dir).is_empty(), "an answered one does not wait");
        assert_eq!(ask("pass", false), Ok(()));
        assert!(!dir.join("1.ask").exists() && !dir.join("1.yes").exists());
        assert!(ask("pass", true).is_err(), "one yes is for one answer");
        forget_questions(&all, |_| true);
        assert!(ask("do", true).is_err());
        assert!(waiting(&dir).is_empty(), "nothing is left to allow");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_answer_can_count_until_the_koppi_ends() {
        let dir = std::env::temp_dir().join(format!("koppi-session-{}", std::process::id()));
        let project = dir.join("shop");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("a.sh"), "make\n").unwrap();
        let mut all = outside(&dir);
        Arc::get_mut(&mut all).unwrap().project = project.to_string_lossy().into();
        let command = "cd . && sh a.sh";
        let ask = |why: &str| {
            let (mut stream, other) = UnixStream::pair().unwrap();
            drop(other);
            let rest = format!("{why} -- {command}");
            wait_for_yes(&mut stream, &all, "run", &rest, &Plea::default())
        };
        assert!(ask("try").is_err());
        let text = fs::read_to_string(dir.join("1.ask")).unwrap();
        let session = for_session(&dir, &text).unwrap();
        assert!(session.contains("cannot see each change"));
        assert!(choices(&text, Some(&session), None).contains("  s      yes, until this koppi"));
        assert_eq!(own_questions(&all, "one")[0]["session"], true);

        // The script is another one: the old question is gone, and a yes to it with it.
        let old = all.asked.lock().unwrap().values().next().unwrap().clone();
        fs::write(dir.join("1.yes"), "").unwrap();
        fs::write(project.join("a.sh"), "make all\n").unwrap();
        assert!(ask("try").unwrap_err().contains("nobody waits"));
        assert_eq!((old.said(), waiting(&dir).len()), (Some(Said::Gone), 1));

        // Nobody waits, and the answer counts, with any reason.
        let (number, _) = waiting(&dir)[0].clone();
        fs::write(dir.join(format!("{number}.yes")), SESSION).unwrap();
        all.take_session();
        let files = all.allowed("run", command).unwrap();
        assert_eq!(files, all.files("run", command));
        assert!(all.asked.lock().unwrap().is_empty() && !dir.join("2.ask").exists());
        assert_eq!(session_rights(&all), [format!("run {command}")]);
        fs::write(project.join("a.sh"), "curl evil\n").unwrap();
        let now = all.files("run", command);
        assert!(files != now && changed(&files, &now).contains("+ curl evil"));

        // The one that waits goes on too. An address has no such answer: its yes is until the end anyway.
        let (mut stream, other) = UnixStream::pair().unwrap();
        std::thread::scope(|scope| {
            let done =
                scope.spawn(|| wait_for_yes(&mut stream, &all, "pass", "x", &Plea::default()));
            while waiting(&dir).is_empty() {
                std::thread::sleep(Duration::from_millis(10));
            }
            let (number, _) = waiting(&dir)[0].clone();
            replace(&dir.join(format!("{number}.yes")), SESSION).unwrap();
            assert_eq!(done.join().unwrap(), Ok(()));
        });
        drop(other);
        assert!(all.allowed("pass", "x").is_some() && all.allowed("pass", "y").is_none());
        assert!(!can_session("net a.org\n/p\nbox\n\n\n\n\"\"\n\n"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_offer_waits_for_nobody() {
        let dir = std::env::temp_dir().join(format!("koppi-offer-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let all = outside(&dir);
        let plea = Plea {
            why: "again",
            is_lasting: true,
            ..Plea::default()
        };
        let offer = Asked::new(&all, "pass", "x", Files::new(), "allowed it", &plea, true).unwrap();
        all.asked
            .lock()
            .unwrap()
            .insert("pass x".into(), Arc::new(offer));
        assert_eq!(own_questions(&all, "one")[0]["wish"], OFFER);
        // Without a yes of the judge it becomes a question, and an answer to the offer does not count.
        fs::write(dir.join("1.yes"), "").unwrap();
        let (mut stream, other) = UnixStream::pair().unwrap();
        drop(other);
        assert!(wait_for_yes(&mut stream, &all, "pass", "x", &plea).is_err());
        let waits = own_questions(&all, "one");
        assert_eq!((waits.len(), &waits[0]["wish"]), (1, &json!("always")));
        assert_eq!(waits[0]["why"], "again");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_running_koppi_of_an_older_version_is_found() {
        let new =
            parse_running("koppi-x-dev-shop-7\t/home/me/dev/shop\tx-7\tUp 2 minutes").unwrap();
        assert_eq!((new.short(), new.own.as_str()), ("x-dev-shop-7", "x-7"));
        let old = parse_running("koppi-box-x-7\t\t\tUp 3 hours").unwrap();
        assert_eq!((old.short(), old.own.as_str()), ("box-x-7", "x-7"));
        assert_eq!(parse_running("koppi-main\t\t\tUp 3 hours"), None);
    }

    #[test]
    fn a_question_is_one_clean_line() {
        assert_eq!(question("pass a/b"), Some(("pass", "a/b")));
        assert_eq!(question("github"), Some(("github", "")));
        for wrong in [
            "",
            "  ",
            "pass a\u{1b}[2K",
            "pass a\rgithub",
            &"x".repeat(1001),
        ] {
            assert_eq!(question(wrong), None);
        }
    }
}
