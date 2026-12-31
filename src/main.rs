//! `koppi`: makes, reaches and rebuilds koppis. A koppi is one big Ubuntu container that is used like
//! a computer (see README.md). This file runs the commands that `plan` makes.

mod audit;
mod clipboard;
mod entry;
mod git;
mod http;
mod isolate;
mod judge;
mod net;
mod plan;
mod rights;
mod tools;

use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use isolate::Answer;
use plan::{Build, LOCAL, Registry, Session, User, args, container, on_host};

macro_rules! base {
    ($($path:literal $program:literal),* $(,)?) => {
        &[$(($path, $program, include_bytes!(concat!("../image/", $path)).as_slice())),*]
    };
}

/// The directory `image/`, the base of each koppi.
const BASE: &[(&str, bool, &[u8])] = base![
    "Containerfile" false,
    "pins" false,
    "fetch" true,
    "root/etc/skel/.zshrc" false,
    "root/etc/systemd/system/koppi-home.service" false,
    "root/etc/systemd/system/user@.service.d/koppi.conf" false,
    "root/etc/systemd/user/pytty.service" false,
    "root/etc/systemd/user/tyttyy-listen.service" false,
    "root/etc/tmpfiles.d/koppi.conf" false,
    "root/usr/local/lib/koppi/home" true,
];

/// The image of koppis themselves, see `koppi image build`.
const AGENT_BASE: &[(&str, bool, &[u8])] = &[
    (
        "Containerfile",
        false,
        include_bytes!("../image/koppi.Containerfile"),
    ),
    ("pins", false, include_bytes!("../image/pins")),
    ("fetch", true, include_bytes!("../image/fetch")),
];

const HELP: &str = "\
koppi - isolates an agent in a container that sees only its project

Usage:
  koppi [--vm|--systemd] -- <command>
                                 run a command in a koppi of this directory (--vm: in a virtual
                                 machine, --systemd: with services). In ~/dev it sees all projects,
                                 and in the home all of it
  koppi list                     the koppis that run, and the machines
  koppi kill <koppi>|all         end one
  koppi asks                     the questions that wait
  koppi allow                    show each question and answer it
  koppi allow|deny <number>      answer one (allow --session: until that koppi ends;
                                 allow --always: write it to koppi.toml)
  koppi rights [drop <number>]   what koppis of this directory have for good, or take one back
  koppi judge [all]              what the judge allowed, denied and left to you, in all projects
  koppi judge <question>         try the judge, which answers for you: 'net example.org' or
                                 'run <why> -- <command>' (needs ~/.config/koppi/judge.md)
  koppi notes [look]             what koppis lack, as the judge read in their logs (look: read the
                                 newest log of this project now)
  koppi notes done <n>|all       forget a note
  koppi log [<project>] [--follow]
                                 all that the newest koppi of a project did
  koppi image build              build the image of koppis, with your own layer in
                                 ~/.config/koppi/image or KOPPI_IMAGE (docs/image.md)

In a koppi:
  koppi ask <pass|token|file|run|net|repo|...> [<which>]
                                 ask the user for one secret, or to run one command outside.
                                 Say why: <which> -- <why>, and for a command run <why> -- '<command>'
  koppi ask --always <...>       the same, and propose to allow it for good: the user says so with one
                                 key. Also read|write <project> and clipboard
  koppi ask --session <...>      the same, and propose to allow it until this koppi ends
  koppi mcp <server>             an MCP server that runs outside, on stdin and stdout
  koppi rights                   what this koppi may use without a question

A koppi has its project and the web. What else it gets without a question is in koppi.toml, in the
project or in a directory above it (docs/isolation.md). A koppi cannot change that file.

Machines (these commands move to pata):
  koppi new <name> [<host>]      make a machine (host: an ssh target; default: this computer)
  koppi shell <name>             a login shell in it
  koppi run <name> -- <command>  run a command in it
  koppi connect <name>           tyttyy serve on stdin and stdout (the transport of pytty)
  koppi start|stop <name>
  koppi diff <name>              what the machine has and its recipe does not
  koppi rebuild <name>           build the recipe again, check the new machine, and swap when no
                                 session works (--swap: always; --no-swap: never)
  koppi back <name>              the machine from before the last swap; again: back to the new one
  koppi rm <name> --yes          remove the container; the home stays
  koppi image build --machine [--arch <amd64|arm64>] [<host>]
                                 build the recipe for this user, on a host with podman or docker
  koppi image send <host> [--arch <arch>] [--from <host>]
                                 copy the built image to a host, where `koppi new` finds it
  koppi image export <file.tar.zst> [--arch <arch>] [--from <host>]
                                 the files of the image as one archive, and <file>.json

The recipe of a machine is the base in koppi and your own layer on it: the directory (or link)
~/.config/koppi/recipe, or KOPPI_RECIPE. See docs/recipe.md.
";

type Result<T> = std::result::Result<T, String>;

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match run(&words) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("koppi: {err}");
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
            println!("koppi {}", env!("CARGO_PKG_VERSION"));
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
        // The older name.
        ["box", rest @ ..] => isolate::run(rest),
        ["--" | "--vm" | "--systemd" | "--podman" | "--default", ..] => isolate::run(words),
        ["answers", pid, project, model, own, log, container, runtime] => {
            isolate::answers(pid, project, model, own, log, container, runtime)
        }
        ["boot", uid, home, project, model] => isolate::boot(uid, home, project, model),
        ["ready", uid] => isolate::ready(uid),
        ["inside", uid, gid, home, project, model, command @ ..] if !command.is_empty() => {
            isolate::inside(uid, gid, home, project, model, command)
                .map(|code| std::process::exit(code))
        }
        ["log"] => isolate::log(None, false),
        ["log", "--follow"] => isolate::log(None, true),
        ["log", project] => isolate::log(Some(project), false),
        ["log", project, "--follow"] => isolate::log(Some(project), true),
        ["kill", name] => isolate::stop(name),
        ["ports", model] => isolate::ports(model),
        ["ports", "--more", model] => isolate::more_ports(model),
        ["enter", model, command @ ..] if !command.is_empty() => isolate::enter(model, command),
        ["gone", agent, process] => isolate::gone(agent, process),
        ["tool", program, args @ ..] => {
            isolate::use_tool(program, args).map(|code| std::process::exit(code))
        }
        ["mcp", name] => isolate::mcp(name),
        ["clipboard", args @ ..] => clipboard::paste(args),
        ["copy", args @ ..] => clipboard::copy(args),
        ["rights"] if std::env::var_os("KOPPI").is_some() => isolate::ask(&["rights"]),
        ["rights"] => isolate::lasting_rights(None),
        ["rights", "drop", number] => isolate::lasting_rights(Some(number)),
        ["ask", rest @ ..] if !rest.is_empty() => isolate::ask(rest),
        ["asks"] => isolate::asks(),
        ["judge"] => isolate::judge_said(10),
        ["judge", "all"] => isolate::judge_said(usize::MAX),
        ["judge", rest @ ..] if !rest.is_empty() => isolate::try_judge(&rest.join(" ")),
        ["notes"] => isolate::notes(None),
        ["notes", "look"] => isolate::look(),
        ["notes", "done", which] => isolate::notes(Some(which)),
        ["allow"] => isolate::answer_all(),
        ["allow", number] => isolate::say(number, Answer::Once),
        ["allow", number, "--session"] => isolate::say(number, Answer::Session),
        ["allow", number, "--always"] => isolate::say(number, Answer::Always),
        ["deny", number] => isolate::say(number, Answer::No),
        ["diff", name] => {
            let text = output(&host_of(name)?, &plan::diff(name))?;
            for line in plan::readable_diff(&text) {
                println!("{line}");
            }
            Ok(())
        }
        ["rebuild", name] => rebuild(name, Swap::WhenIdle),
        ["rebuild", name, "--swap"] | ["rebuild", "--swap", name] => rebuild(name, Swap::Now),
        ["rebuild", name, "--no-swap"] | ["rebuild", "--no-swap", name] => {
            rebuild(name, Swap::Never)
        }
        ["back", name] => back(name),
        ["image", "build"] => own_image(),
        ["image", "build", "--machine", rest @ ..] => image("build", rest),
        ["image", "build", ..] => {
            Err("the recipe of a machine is built with: koppi image build --machine".into())
        }
        ["image", verb @ ("send" | "export"), rest @ ..] => image(verb, rest),
        ["rm", name, "--yes"] => remove(name),
        ["rm", _] => Err("this ends all programs of the koppi: add --yes".into()),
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
    // A script is long, and its first line says enough.
    let line = line.join(" ");
    let short: String = line
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(160)
        .collect();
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
    Ok(state.join("koppi/koppis"))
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
    host.ok_or_else(|| format!("no machine has the name {name}: see `koppi list`"))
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
    let recipe = Recipe::read()?;
    let arch = arch_of(host)?;
    let own = recipe.own_layer()?;
    let image = plan::recipe_image("recipe", arch, &recipe.hash(&user, own.as_deref()));
    if quiet(host, &plan::has_image(&image)).is_err() {
        step("building the image (some minutes; a host that has it does not build it again)");
        recipe.build(host, &user, arch)?;
    }
    prepare_host(host)?;
    quiet(host, &plan::create(name, &container(name), &image, &user))?;
    let start = || {
        quiet(host, &args(&["podman", "start", &container(name)]))?;
        wait_for_user_session(name, host, &user)?;
        quiet(host, &plan::enable_at_boot(name))
    };
    start().inspect_err(|_| {
        let _ = quiet(host, &args(&["podman", "rm", "-f", "-v", &container(name)]));
    })?;
    write_registry(|registry| registry.set(name, host))?;
    step(&format!("{name} runs on {host}: koppi shell {name}"));
    Ok(())
}

/// The mounts of a koppi must be there before it.
fn prepare_host(host: &str) -> Result<()> {
    let script = "mkdir -p \"$HOME/.local/bin\" && systemctl --user enable --now podman.socket";
    quiet(host, &args(&["sh", "-c", script]))
}

fn arch_of(host: &str) -> Result<&'static str> {
    let name = output(host, &args(&["uname", "-m"]))?;
    plan::arch(&name).ok_or_else(|| format!("{host}: no recipe for the CPU {name}"))
}

/// The base and the own layer of the user, as tar archives for a build.
struct Recipe {
    base: Vec<u8>,
    own: Option<PathBuf>,
}

impl Recipe {
    fn read() -> Result<Self> {
        Self::at("KOPPI_RECIPE", ".config/koppi/recipe", BASE)
    }

    /// The layer of the user is in the directory that the variable `set` names, or in `usual` of the home.
    fn at(set: &str, usual: &str, base: &[(&str, bool, &[u8])]) -> Result<Self> {
        let set = std::env::var_os(set).filter(|dir| !dir.is_empty());
        let own = match set {
            Some(dir) => Some(PathBuf::from(dir)),
            None => std::env::var_os("HOME")
                .map(|home| Path::new(&home).join(usual))
                .filter(|dir| dir.exists()),
        };
        if let Some(dir) = own
            .as_ref()
            .filter(|dir| !dir.join("Containerfile").is_file())
        {
            return Err(format!("no Containerfile in the recipe {}", dir.display()));
        }
        Ok(Self {
            base: plan::tar(base),
            own,
        })
    }

    /// The archive of the own layer, the same bytes for the same files. `prepare` in it makes
    /// what git does not have, such as the sources of private programs.
    fn own_layer(&self) -> Result<Option<Vec<u8>>> {
        let Some(dir) = &self.own else {
            return Ok(None);
        };
        if dir.join("prepare").is_file() {
            let status = Command::new("./prepare")
                .current_dir(dir)
                .stdin(Stdio::null())
                .stdout(std::io::stderr())
                .status();
            if !status.is_ok_and(|status| status.success()) {
                return Err(format!("{}/prepare failed", dir.display()));
            }
        }
        let out = Command::new("tar")
            .args([
                "--create",
                "--sort=name",
                "--mtime=@0",
                "--owner=0",
                "--group=0",
            ])
            .args([
                "--numeric-owner",
                "--mode=go-w",
                "--exclude=./.git",
                "--directory",
            ])
            .arg(dir)
            .arg(".")
            .output()
            .map_err(|err| format!("tar: {err}"))?;
        if !out.status.success() {
            return Err(format!("tar: {}", String::from_utf8_lossy(&out.stderr)));
        }
        Ok(Some(out.stdout))
    }

    fn hash(&self, user: &User, own: Option<&[u8]>) -> String {
        let user = format!("{}\t{}\t{}", user.name, user.uid, user.home);
        plan::hash(&[user.as_bytes(), &self.base, own.unwrap_or_default()])
    }

    fn build(&self, host: &str, user: &User, arch: &str) -> Result<Built> {
        let own = self.own_layer()?;
        let hash = self.hash(user, own.as_deref());
        let base_hash = self.hash(user, None);
        let day = output(LOCAL, &args(&["date", "-u", "+%F"]))?;
        let base = plan::recipe_image("base", arch, &base_hash);
        let image = plan::recipe_image("recipe", arch, &hash);
        let plan = |hash| Build {
            user,
            arch,
            hash,
            day: &day,
        };
        step(&format!("building the base for {arch} on {host}"));
        feed(
            host,
            &plan::build(&base, None, &plan(&base_hash)),
            &self.base,
        )?;
        if let Some(own) = &own {
            step("building your own layer");
            feed(host, &plan::build(&image, Some(&base), &plan(&hash)), own)?;
        } else {
            step("there is no layer of your own (docs/recipe.md): the image is the base");
            quiet(host, &plan::tag(&base, &image))?;
        }
        quiet(host, &plan::tag(&image, &plan::newest_image(arch)))?;
        Ok(Built { image, base, hash })
    }
}

struct Built {
    image: String,
    base: String,
    hash: String,
}

/// Runs `line` on `host` with `input` on its stdin.
fn feed(host: &str, line: &[String], input: &[u8]) -> Result<()> {
    let line = on_host(host, false, line);
    let mut child = command(&line)
        .stdin(Stdio::piped())
        .stdout(std::io::stderr())
        .spawn()
        .map_err(|err| failed(&line, err))?;
    let written = child.stdin.take().expect("piped").write_all(input);
    let status = child.wait().map_err(|err| failed(&line, err))?;
    if !status.success() {
        return Err(failed(&line, "the build failed"));
    }
    written.map_err(|err| failed(&line, err))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Swap {
    Now,
    WhenIdle,
    Never,
}

fn rebuild(name: &str, when: Swap) -> Result<()> {
    let host = host_of(name)?;
    let user = user_of(&host)?;
    let arch = arch_of(&host)?;
    let recipe = Recipe::read()?;
    let next = plan::next_image(name);
    let label = "--format={{index .Config.Labels \"koppi.recipe\"}}\t{{.Id}}";
    let ready = output(&host, &args(&["podman", "image", "inspect", label, &next]));
    let running = args(&["podman", "inspect", "--format={{.Image}}", &container(name)]);
    let running = output(&host, &running).unwrap_or_default();
    // A swap after `rebuild --no-swap` (the timer) takes the image that is ready.
    let hash = recipe.hash(&user, recipe.own_layer()?.as_deref());
    let is_ready = ready.is_ok_and(|ready| {
        ready
            .split_once('\t')
            .is_some_and(|(recipe, id)| recipe == hash && id != running)
    });
    if when == Swap::Now && is_ready {
        step("the image of this recipe is ready already");
    } else {
        let built = recipe.build(&host, &user, arch)?;
        step("checking it in a koppi with an empty home and no network");
        eprintln!(
            "{}",
            output(&host, &plan::check(name, &built.image, &user))?
        );
        quiet(&host, &plan::tag(&built.image, &next))?;
        let keep = [built.image, built.base, plan::newest_image(arch)];
        let _ = quiet(&host, &plan::tidy(&keep));
        step(&format!("ready: recipe {}", built.hash));
    }

    let sessions = sessions(name, &host, &user);
    let works = match &sessions {
        Ok(sessions) => sessions.iter().any(Session::works),
        Err(err) => {
            step(&format!("the sessions are unknown: {err}"));
            true
        }
    };
    let sessions = sessions.unwrap_or_default();
    let swap = when == Swap::Now || (when == Swap::WhenIdle && !works);
    say_what_ends(&sessions, swap);
    if !swap {
        step(&format!("not swapped: koppi rebuild {name} --swap"));
        return Ok(());
    }
    prepare_host(&host)?;
    step("swapping");
    quiet(&host, &plan::swap(name, &next, &user))?;
    step(&format!("{name} is new; the way back: koppi back {name}"));
    Ok(())
}

fn back(name: &str) -> Result<()> {
    let host = host_of(name)?;
    let user = user_of(&host)?;
    // The koppi may be broken: its sessions are then unknown, and the way back must still work.
    say_what_ends(&sessions(name, &host, &user).unwrap_or_default(), true);
    quiet(&host, &plan::back(name, &user))?;
    step(&format!(
        "the old {name} runs; the new one: koppi back {name}"
    ));
    Ok(())
}

fn sessions(name: &str, host: &str, user: &User) -> Result<Vec<Session>> {
    let text = output(
        host,
        &plan::exec(name, user, false, &plan::sessions_query()),
    )?;
    let sessions = text
        .lines()
        .map(|line| Session::parse(line).ok_or_else(|| format!("not understood: {line}")));
    let sessions: Result<Vec<Session>> = sessions.collect();
    Ok(sessions?.into_iter().filter(Session::runs).collect())
}

fn say_what_ends(sessions: &[Session], now: bool) {
    let verb = if now { "end" } else { "would end" };
    step(&format!("{} sessions {verb}", sessions.len()));
    for session in sessions {
        let works = if session.works() { "  works now" } else { "" };
        eprintln!("    {}{works}", session.describe());
    }
}

// --- images ---

/// The image of koppis, for this computer. The one before stays when the build fails, and koppis that run keep theirs.
fn own_image() -> Result<()> {
    let recipe = Recipe::at("KOPPI_IMAGE", ".config/koppi/image", AGENT_BASE)?;
    let own = recipe.own_layer()?;
    let user = user_of(LOCAL)?;
    let arch = arch_of(LOCAL)?;
    let hash = plan::hash(&[&recipe.base, own.as_deref().unwrap_or_default()]);
    let day = output(LOCAL, &args(&["date", "-u", "+%F"]))?;
    let build = Build {
        user: &user,
        arch,
        hash: &hash,
        day: &day,
    };
    let (base, image) = (plan::agent_base(arch), plan::agent_image(arch));
    step("building the base of the image");
    feed(LOCAL, &plan::build(&base, None, &build), &recipe.base)?;
    if let Some(own) = &own {
        step("building your own layer");
        feed(LOCAL, &plan::build(&image, Some(&base), &build), own)?;
    } else {
        step("there is no layer of your own (docs/image.md): the image is the base");
        quiet(LOCAL, &plan::tag(&base, &image))?;
    }
    let _ = quiet(LOCAL, &plan::prune());
    println!("{image}");
    Ok(())
}

fn image(verb: &str, words: &[&str]) -> Result<()> {
    let (mut arch, mut from, mut place) = (None, None, None);
    let mut words = words.iter();
    while let Some(&word) = words.next() {
        let mut value = || words.next().copied().ok_or(format!("{word} needs a value"));
        match word {
            "--arch" => {
                let name = value()?;
                arch = Some(plan::arch(name).ok_or(format!("no recipe for the CPU {name}"))?);
            }
            "--from" if verb != "build" => from = Some(value()?),
            _ if word.starts_with('-') || place.is_some() => {
                return Err(format!("I do not understand {word}"));
            }
            _ => place = Some(word),
        }
    }
    let on = if verb == "build" { place } else { from }.unwrap_or(LOCAL);
    if !plan::valid_host(on) {
        return Err(format!("not an ssh target: {on}"));
    }
    if verb == "build" {
        let arch = arch.map_or_else(|| arch_of(on), Ok)?;
        // The host of the build can be another kind of computer: the image is for this user.
        let built = Recipe::read()?.build(on, &user_of(LOCAL)?, arch)?;
        println!("{}", built.image);
        return Ok(());
    }
    let place = place.ok_or("to where? See `koppi help`")?;
    match verb {
        "send" => {
            if !plan::valid_host(place) {
                return Err(format!("not an ssh target: {place}"));
            }
            let arch = arch.map_or_else(|| arch_of(place), Ok)?;
            let image = Recipe::read()?;
            let own = image.own_layer()?;
            let hash = image.hash(&user_of(LOCAL)?, own.as_deref());
            let image = plan::recipe_image("recipe", arch, &hash);
            quiet(on, &plan::has_image(&image))
                .map_err(|_| format!("{on} has no {image}: koppi image build --machine"))?;
            let source = on_host(on, false, &plan::save(&image));
            let mut source_child = command(&source)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()
                .map_err(|err| failed(&source, err))?;
            let target = on_host(place, false, &plan::load());
            let loaded = command(&target)
                .stdin(source_child.stdout.take().expect("piped"))
                .status()
                .map_err(|err| failed(&target, err))?;
            let saved = source_child.wait().map_err(|err| failed(&source, err))?;
            if !loaded.success() || !saved.success() {
                return Err("the copy failed".into());
            }
            println!("{image}");
            Ok(())
        }
        _ => {
            let arch = arch.map_or_else(|| arch_of(on), Ok)?;
            export(on, arch, Path::new(place))
        }
    }
}

fn export(host: &str, arch: &str, file: &Path) -> Result<()> {
    let image = plan::newest_image(arch);
    let io = |err: std::io::Error| format!("{}: {err}", file.display());
    let part = file.with_extension("part");
    let line = on_host(host, false, &plan::export(&image));
    let status = command(&line)
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(&part).map_err(io)?)
        .status()
        .map_err(|err| failed(&line, err))?;
    if !status.success() {
        let _ = std::fs::remove_file(&part);
        return Err(failed(&line, "the export failed"));
    }
    let labels = output(host, &plan::labels(&image))?;
    let [recipe, user, uid, home] = labels.split('\t').collect::<Vec<_>>()[..] else {
        return Err(format!("{image} is not an image of koppi"));
    };
    let script = r#"set -e; sha256sum < "$1" | cut -d' ' -f1; zstd -q -dc < "$1" | wc -c"#;
    let text = part.display().to_string();
    let sums = output(LOCAL, &args(&["sh", "-c", script, "koppi", &text]))?;
    let (sum, size) = sums.split_once('\n').ok_or("no checksum")?;
    let json = format!(
        "{{\"format\":1,\"arch\":\"{arch}\",\"recipe\":\"{recipe}\",\"user\":\"{user}\",\
         \"uid\":{uid},\"home\":\"{home}\",\"size_unpacked\":{},\"sha256\":\"{sum}\"}}\n",
        size.trim()
    );
    std::fs::rename(&part, file).map_err(io)?;
    std::fs::write(format!("{}.json", file.display()), json).map_err(io)
}

/// systemd in the koppi makes the runtime directory of the user a moment after the start.
fn wait_for_user_session(name: &str, host: &str, user: &User) -> Result<()> {
    let ready = args(&["sh", "-c", "test -S \"$XDG_RUNTIME_DIR/systemd/private\""]);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match quiet(host, &plan::exec(name, user, false, &ready)) {
            Ok(()) => return Ok(()),
            Err(err) if Instant::now() > deadline => {
                return Err(format!("systemd did not start in the koppi: {err}"));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(300)),
        }
    }
}

fn list() -> Result<()> {
    println!("koppis:");
    match isolate::running() {
        Ok(all) if all.is_empty() => println!("  none runs"),
        Ok(all) => all.iter().for_each(|line| println!("  {line}")),
        Err(why) => println!("  {why}"),
    }
    let registry = registry()?;
    if registry.iter().next().is_none() {
        return Ok(());
    }
    println!("\nmachines (their commands move to pata):");
    for (name, host) in registry.iter() {
        let format = "--format={{.State.Status}}";
        let line = args(&["podman", "inspect", format, &container(name)]);
        let state = output(host, &line).unwrap_or_else(|_| "unreachable".into());
        println!("  {name}\t{host}\t{state}");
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

fn remove(name: &str) -> Result<()> {
    let host = host_of(name)?;
    quiet(
        &host,
        &args(&["podman", "rm", "--force", "--volumes", &container(name)]),
    )?;
    quiet(&host, &plan::disable_at_boot(name))?;
    write_registry(|registry| registry.remove(name))
}
