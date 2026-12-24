//! `peti`: makes, reaches, saves and moves petis. A peti is one big Ubuntu container that is
//! used like a computer (see README.md). This file runs the commands that `plan` makes.

mod plan;

use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use plan::{LOCAL, Registry, User, args, container, image, on_host};

const CONTAINERFILE: &str = include_str!("../image/Containerfile");
/// How many saves of a peti stay on its host.
const KEEP_SAVES: usize = 7;

const HELP: &str = "\
peti - one big Ubuntu container that is used like a computer

Usage:
  peti new <name> [<host>]       make a peti (host: an ssh target; default: this computer)
  peti list                      the petis, their hosts and states
  peti shell <name>              a login shell in the peti
  peti run <name> -- <command>   run a command in the peti
  peti connect <name>            tyttyy serve on stdin and stdout (the transport of pytty)
  peti start|stop <name>
  peti save <name>               save the installed system as an image (the home is not in it)
  peti move <name> <host>        stop, save, copy, start on another host
  peti rm <name> --yes           remove the container; its saves and the home stay
";

type Result<T> = std::result::Result<T, String>;

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match run(&words) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("peti: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run(words: &[&str]) -> Result<()> {
    match words {
        [] | ["help" | "--help" | "-h"] => {
            print!("{HELP}");
            Ok(())
        }
        ["--version"] => {
            println!("peti {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        ["new", name] => new(name, LOCAL),
        ["new", name, host] => new(name, host),
        ["list"] => list(),
        ["shell", name] => enter(name, true, &args(&["zsh", "-l"])),
        ["run", name, "--", command @ ..] if !command.is_empty() => {
            enter(name, false, &args(command))
        }
        ["connect", name] => enter(name, false, &args(&["tyttyy", "serve"])),
        [verb @ ("start" | "stop"), name] => {
            let host = host_of(name)?;
            quiet(&host, &args(&["podman", verb, &container(name)]))
        }
        ["save", name] => {
            let host = host_of(name)?;
            println!("saved {}", save(name, &host)?);
            Ok(())
        }
        ["move", name, host] => move_to(name, host),
        ["rm", name, "--yes"] => remove(name),
        ["rm", _] => Err("this removes the installed system of the peti: add --yes".into()),
        _ => Err(format!("I do not understand this\n\n{HELP}")),
    }
}

// --- running programs ---

fn command(line: &[String]) -> Command {
    let mut command = Command::new(&line[0]);
    command.args(&line[1..]);
    command
}

fn failed(line: &[String], what: impl std::fmt::Display) -> String {
    let short: String = line.join(" ").chars().take(160).collect();
    format!("{what}\n  in: {short}")
}

/// The output of `line` on `host`; an error with its stderr when it fails.
fn output(host: &str, line: &[String]) -> Result<String> {
    let line = on_host(host, false, line);
    let out = command(&line)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| failed(&line, err))?;
    if !out.status.success() {
        return Err(failed(&line, String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn quiet(host: &str, line: &[String]) -> Result<()> {
    output(host, line).map(drop)
}

fn step(text: &str) {
    eprintln!("- {text}");
}

// --- the registry ---

fn registry_path() -> Result<PathBuf> {
    let dir = |var: &str| std::env::var_os(var).filter(|dir| !dir.is_empty());
    let state = dir("XDG_STATE_HOME").map(PathBuf::from);
    let home = || dir("HOME").map(|home| PathBuf::from(home).join(".local/state"));
    let state = state.or_else(home).ok_or("HOME is not set")?;
    Ok(state.join("peti/petis"))
}

fn registry() -> Result<Registry> {
    let path = registry_path()?;
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(Registry::parse(&text)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Registry::default()),
        Err(err) => Err(format!("{}: {err}", path.display())),
    }
}

fn write_registry(change: impl FnOnce(&mut Registry)) -> Result<()> {
    let mut registry = registry()?;
    change(&mut registry);
    let path = registry_path()?;
    let write = || {
        std::fs::create_dir_all(path.parent().unwrap_or(&path))?;
        let new = path.with_extension("new");
        std::fs::write(&new, registry.to_text())?;
        std::fs::rename(&new, &path)
    };
    write().map_err(|err| format!("{}: {err}", path.display()))
}

fn host_of(name: &str) -> Result<String> {
    let host = registry()?.host(name).map(str::to_owned);
    host.ok_or_else(|| format!("no peti has the name {name}: see `peti list`"))
}

fn user_of(host: &str) -> Result<User> {
    let text = output(host, &plan::user_query())?;
    User::parse(&text).ok_or_else(|| format!("{host}: not a usable user (root?): {text}"))
}

// --- verbs ---

fn new(name: &str, host: &str) -> Result<()> {
    if !plan::valid_name(name) {
        return Err("a name has only a-z, 0-9 and -".into());
    }
    if !plan::valid_host(host) {
        return Err(format!("not an ssh target: {host}"));
    }
    if let Some(host) = registry()?.host(name) {
        return Err(format!("{name} exists already on {host}"));
    }
    let user = user_of(host)?;
    let base = plan::base_image(CONTAINERFILE);
    if quiet(host, &args(&["podman", "image", "exists", &base])).is_err() {
        step("building the first image (a few minutes, once for each host)");
        build(host, &base, &user)?;
    }
    create_and_start(name, host, &base, &user)?;
    write_registry(|registry| registry.set(name, host))?;
    step(&format!("{name} runs on {host}: peti shell {name}"));
    Ok(())
}

fn build(host: &str, image: &str, user: &User) -> Result<()> {
    let line = on_host(host, false, &plan::build(image, user));
    let mut child = command(&line)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .map_err(|err| failed(&line, err))?;
    let mut stdin = child.stdin.take().expect("piped");
    let written = stdin.write_all(CONTAINERFILE.as_bytes());
    drop(stdin);
    let status = child.wait().map_err(|err| failed(&line, err))?;
    if !status.success() {
        return Err(failed(&line, "the build failed"));
    }
    written.map_err(|err| failed(&line, err))
}

fn create_and_start(name: &str, host: &str, image: &str, user: &User) -> Result<()> {
    // The socket directory must be there before the mount.
    quiet(
        host,
        &args(&["systemctl", "--user", "enable", "--now", "podman.socket"]),
    )?;
    quiet(host, &plan::create(name, image, user))?;
    let start = || {
        quiet(host, &args(&["podman", "start", &container(name)]))?;
        quiet(host, &plan::prepare(name, user))?;
        wait_for_user_session(name, host, user)?;
        quiet(host, &plan::enable_at_boot(name))
    };
    start().inspect_err(|_| {
        let _ = quiet(host, &args(&["podman", "rm", "-f", &container(name)]));
    })
}

/// systemd in the peti makes the runtime directory of the user a moment after the start.
fn wait_for_user_session(name: &str, host: &str, user: &User) -> Result<()> {
    let ready = args(&["sh", "-c", "test -S \"$XDG_RUNTIME_DIR/systemd/private\""]);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match quiet(host, &plan::exec(name, user, false, &ready)) {
            Ok(()) => return Ok(()),
            Err(err) if Instant::now() > deadline => {
                return Err(format!("systemd did not start in the peti: {err}"));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(300)),
        }
    }
}

fn list() -> Result<()> {
    let registry = registry()?;
    for (name, host) in registry.iter() {
        let format = "--format={{.State.Status}}";
        let line = args(&["podman", "inspect", format, &container(name)]);
        let state = output(host, &line).unwrap_or_else(|_| "unreachable".into());
        println!("{name}\t{host}\t{state}");
    }
    Ok(())
}

/// Replaces this process: signals, the terminal and the exit status are those of the command.
fn enter(name: &str, tty: bool, inside: &[String]) -> Result<()> {
    let host = host_of(name)?;
    // One question less on the way of each new connection: the user of this computer is
    // known, and that of another host does not change.
    let user = cached_user(&host)?;
    let line = on_host(&host, tty, &plan::exec(name, &user, tty, inside));
    Err(failed(&line, command(&line).exec()))
}

fn cached_user(host: &str) -> Result<User> {
    let file: String = host
        .chars()
        .map(|c| if c == '/' { '_' } else { c })
        .collect();
    let path = registry_path()?.with_file_name(format!("user-{file}"));
    if let Some(user) = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| User::parse(&t))
    {
        return Ok(user);
    }
    let user = user_of(host)?;
    let text = format!("{}\t{}\t{}\n", user.name, user.uid, user.home);
    let _ = std::fs::write(&path, text);
    Ok(user)
}

fn save(name: &str, host: &str) -> Result<String> {
    let tag = output(host, &args(&["date", "+%Y%m%d-%H%M%S"]))?;
    let saved = image(name, &tag);
    quiet(
        host,
        &args(&["podman", "commit", "--quiet", &container(name), &saved]),
    )?;
    quiet(
        host,
        &args(&["podman", "tag", &saved, &image(name, "latest")]),
    )?;
    let filter = format!("--filter=reference=localhost/peti-{name}");
    let tags = output(
        host,
        &args(&["podman", "images", &filter, "--format={{.Tag}}"]),
    )?;
    let tags: Vec<String> = tags.lines().map(str::to_owned).collect();
    for old in plan::old_saves(&tags, KEEP_SAVES) {
        // A save that a container uses stays.
        let _ = quiet(host, &args(&["podman", "rmi", &image(name, &old)]));
    }
    Ok(saved)
}

fn move_to(name: &str, target: &str) -> Result<()> {
    let source = host_of(name)?;
    if !plan::valid_host(target) {
        return Err(format!("not an ssh target: {target}"));
    }
    if source == target {
        return Err(format!("{name} is on {target} already"));
    }
    let (from, to) = (user_of(&source)?, user_of(target)?);
    if from != to {
        return Err(format!(
            "the user must be the same on both hosts: {from:?} and {to:?}"
        ));
    }
    if quiet(
        target,
        &args(&["podman", "container", "exists", &container(name)]),
    )
    .is_ok()
    {
        return Err(format!(
            "{target} has a container {} already",
            container(name)
        ));
    }
    step("stopping: programs in the peti end, agents continue later with --resume");
    quiet(&source, &args(&["podman", "stop", &container(name)]))?;
    let moved = (|| {
        step("saving");
        let saved = save(name, &source)?;
        step(&format!("copying {saved}"));
        copy_image(name, &saved, &source, target)?;
        step(&format!("starting on {target}"));
        create_and_start(name, target, &saved, &to)?;
        write_registry(|registry| registry.set(name, target))
    })();
    if let Err(err) = moved {
        step(&format!("starting again on {source}"));
        quiet(&source, &args(&["podman", "start", &container(name)]))?;
        return Err(err);
    }
    // The old container stays as a way back, but it must not start at the next boot.
    let old = format!("{}-old", container(name));
    let _ = quiet(&source, &args(&["podman", "rm", "-f", &old]));
    quiet(&source, &plan::disable_at_boot(name))?;
    quiet(
        &source,
        &args(&["podman", "rename", &container(name), &old]),
    )?;
    step(&format!(
        "{name} runs on {target}; the old one is {old} on {source}"
    ));
    Ok(())
}

/// The image goes from `source` to `target` as a directory of layers. The directory stays on
/// both hosts, so the next move sends only the layers that are new.
fn copy_image(name: &str, image: &str, source: &str, target: &str) -> Result<()> {
    let (save, load) = (plan::save_layers(name, image), plan::load_layers(name));
    let layers = plan::layers(name);
    quiet(source, &save)?;
    match plan::copy_layers(&layers, source, target) {
        Some(copy) => quiet(LOCAL, &copy)?,
        // Between two remote hosts it goes through this computer: they need no way to each
        // other.
        None => {
            for (from, to) in [(source, LOCAL), (LOCAL, target)] {
                quiet(
                    LOCAL,
                    &plan::copy_layers(&layers, from, to).expect("one side is local"),
                )?;
            }
        }
    }
    quiet(target, &load)?;
    // The name of the image is not a part of the directory.
    quiet(
        target,
        &args(&["podman", "tag", &image_of_layers(name), image]),
    )
}

fn image_of_layers(name: &str) -> String {
    image(name, "moved")
}

fn remove(name: &str) -> Result<()> {
    let host = host_of(name)?;
    quiet(&host, &args(&["podman", "rm", "--force", &container(name)]))?;
    quiet(&host, &plan::disable_at_boot(name))?;
    write_registry(|registry| registry.remove(name))
}
