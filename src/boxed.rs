//! `koppi box`: a command in a container of its own that sees one project, and `koppi ask`,
//! with which it gets one secret at a time when the user says yes outside. See docs/box.md.

use std::fs;
use std::io::{BufRead, BufReader, IsTerminal, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::audit::{self, Log, Stops};
use crate::http::Head;
use crate::rights::{self, Rights};
use crate::{entry, git, net};

type Result<T> = std::result::Result<T, String>;

/// Where a box has the socket for its questions.
pub const ASK: &str = "/run/koppi/ask";
/// The settings go with the rules of the agents: they have versions and are on each computer. A box
/// can only read them.
const SETTINGS: &str = "dev/agents/koppi";
const RIGHTS_FILE: &str = "dev/agents/koppi/rights";
const GIVES_FILE: &str = "dev/agents/koppi/gives";
const STOPS_FILE: &str = "dev/agents/koppi/stops";
/// The programs of a box that stand in for those outside.
const TOOLS: &str = "/run/koppi/bin";
/// Of a box, below its own directory: where the user gives it more.
const CONTROL: &str = "control";
/// `pass <name>` and `pass show <name>` work in a box as they do outside.
const PASS: &str = "#!/bin/sh\n[ \"$1\" = show ] && shift\nexec koppi ask pass \"$@\"\n";
/// So does `tokenhub lease <provider> [<account>] --print-token`.
const TOKENHUB: &str = r#"#!/bin/sh
fail() { echo "tokenhub: a box only has: tokenhub lease <provider> [<account>] --print-token" >&2; exit 2; }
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
/// An answer is a secret, not a file.
const LONGEST: u64 = 1 << 20;
/// A question that nobody answered.
const PATIENCE: Duration = Duration::from_secs(30 * 60);

/// What a box can ask for besides tokens, when ~/dev/agents/koppi/gives does not say more.
const GIVES: &str = "pass = pass show -- {}
";

// --- pure logic ---

/// One directory of the computer in the box.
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

/// Runs as root in a new box: the user of the image becomes `agent`. What the box installs is gone with it, but not its home.
const START: &str = r#"
id -un "$1" >/dev/null 2>&1 || useradd -M -U -u "$1" -s /usr/bin/zsh agent || exit 1
user=$(id -un "$1") && { [ "$user" = agent ] || {
    usermod -l agent -d /home/agent "$user" && groupmod -n agent "$(id -gn "$1")"
}; } || exit 1
rm -f /etc/sudoers.d/* && echo 'agent ALL=(ALL) NOPASSWD:ALL' > /etc/sudoers.d/agent && chmod 440 /etc/sudoers.d/agent
printf 'Defaults env_keep += "http_proxy https_proxy HTTP_PROXY HTTPS_PROXY no_proxy NO_PROXY"\n' >> /etc/sudoers.d/agent
# The rules and settings of the user name these places.
ln -sfn /p /home/agent/dev
old=$2
[ -e "$old" ] || { mkdir -p "$(dirname "$old")" && ln -s /home/agent "$old"; }
mkdir -p /home/agent/.local && ln -sfn /usr/local/bin /home/agent/.local/bin && chown -h agent:agent /home/agent/.local /home/agent/.local/bin
"#;

/// The arguments of podman up to the image. All that is not named here is not in the box.
pub fn podman(name: &str, ids: Ids, tty: bool, env: &[String], mounts: &[Mount]) -> Vec<String> {
    let mut out: Vec<String> = [
        "run",
        "--rm",
        // The first process needs these to hold programs. It takes them from all others.
        "--cap-add=SYS_ADMIN,SYS_PTRACE",
        "--interactive",
        "--pull=never",
        "--name",
        name,
        "--hostname=box",
        "--network=none",
        "--user=0:0",
        "--security-opt=label=disable",
        "--shm-size=1g",
        "--tz=local",
        // Ctrl-P is for the program. Podman does not take an empty list from inside a koppi.
        "--detach-keys=ctrl-^,ctrl-^,ctrl-^,ctrl-^",
        "--workdir=/w",
        "--entrypoint=",
    ]
    .map(str::to_owned)
    .to_vec();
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

/// The environment variables that go into a box. Others can be a secret or lead to something
/// outside.
pub fn is_shown(name: &str) -> bool {
    const NAMES: [&str; 5] = [
        "LANG",
        "TERM",
        "COLORTERM",
        "DISABLE_AUTOUPDATER",
        "CLAUDE_CODE_SANDBOXED",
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

/// A project is a directory in the home, but not one that has others or settings in it.
pub fn check_project(home: &str, project: &str) -> Result<()> {
    let dev = format!("{home}/dev");
    let inside = Path::new(project)
        .strip_prefix(home)
        .map_err(|_| format!("{project} is not in the home: a box is for one project"))?;
    let first = inside
        .components()
        .next()
        .map(|c| c.as_os_str().to_string_lossy());
    match first {
        None => Err("this is the whole home: go to a project first".into()),
        Some(name) if name.starts_with('.') => {
            Err(format!("{project} has settings, not a project"))
        }
        _ if project == dev => Err("this has all projects: go to one first".into()),
        _ => Ok(()),
    }
}

/// The command for a question, from the lines `<name> = <command>`. `{}` is what comes after the
/// name. It is one word of the command and no shell reads it.
pub fn give(gives: &str, name: &str, rest: &str) -> Result<Vec<String>> {
    let line = gives.lines().rev().find_map(|line| {
        let (key, command) = line.split_once('=')?;
        (key.trim() == name && !line.starts_with('#')).then_some(command.trim())
    });
    let line = line.ok_or_else(|| format!("nothing gives {name:?}"))?;
    let takes = line.split_whitespace().any(|word| word == "{}");
    if takes == rest.is_empty() {
        return Err(if takes {
            format!("{name} needs to know which one")
        } else {
            format!("{name} takes nothing more")
        });
    }
    check_name(rest)?;
    let word = |word: &str| if word == "{}" { rest } else { word }.to_owned();
    Ok(line.split_whitespace().map(word).collect())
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
            "a token of GitHub is for all repositories, so a box gets none. git works for \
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
    let fine = !text.is_empty() && text.len() <= 300 && !text.chars().any(char::is_control);
    fine.then(|| text.split_once(' ').unwrap_or((text, "")))
        .map(|(name, rest)| (name, rest.trim()))
}

// --- the box ---

fn home() -> Result<PathBuf> {
    std::env::home_dir().ok_or_else(|| "there is no home".into())
}

/// The questions of all boxes: only outside of them. In the home, because podman runs on the host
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

pub fn run(words: &[&str]) -> Result<()> {
    if Path::new(ASK).exists() {
        return Err("this is in a box already".into());
    }
    let (wants, words) = match words {
        ["--vm", rest @ ..] => (Some(true), rest),
        ["--podman", rest @ ..] => (Some(false), rest),
        all => (None, all),
    };
    let command = match words {
        ["--", command @ ..] if !command.is_empty() => command,
        [] => &["zsh"][..],
        _ => return Err("koppi box [--vm|--podman] [-- <command>]".into()),
    };
    let home = home()?;
    let project = std::env::current_dir().and_then(fs::canonicalize);
    let project = project.map_err(|err| format!("the project: {err}"))?;
    let project_text = project.to_string_lossy().into_owned();
    check_project(&home.to_string_lossy(), &project_text)?;
    let mut rights = rights_of(&home, &project_text)?;
    if let Some(vm) = wants {
        rights.runtime = vec![if vm { "vm" } else { "podman" }.to_owned()];
    }
    let own = own_name();
    let run = questions()?.join(&own);
    // The remains of a box with the same number.
    let _ = fs::remove_dir_all(&run);
    let done = start(&home, &project, &rights, &own, &run, command);
    // Only an error comes back. After the start, the one that answers does this.
    let _ = fs::remove_dir_all(&run);
    done
}

/// Koppis can share one home and one podman, and have the same numbers of processes.
fn own_name() -> String {
    let host = fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    let host: String = host
        .trim()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect();
    format!("{host}-{}", std::process::id())
}

fn start(
    home: &Path,
    project: &Path,
    rights: &Rights,
    own: &str,
    run: &Path,
    command: &[&str],
) -> Result<()> {
    let project_text = project.to_string_lossy().into_owned();
    let name = claude_name(&project_text);
    let state = home.join(".local/state/koppi/box").join(&name);
    let conversations = home.join(".claude/projects").join(&name);
    let logs = home.join(".local/state/koppi/log").join(&name);
    for dir in [state.as_path(), &conversations, &logs, run] {
        private(dir)?;
    }
    // Two boxes can start at the same time. The lock ends with this process, or as it becomes podman.
    let lock = questions()?.join("lock");
    let lock = fs::File::create(&lock).map_err(|err| format!("{}: {err}", lock.display()))?;
    lock.lock().map_err(|err| format!("the lock: {err}"))?;
    let stops = stops(home)?;
    seed_claude(home, &state)?;
    // Podman would make the places of the mounts as its own root, and the user could not delete them.
    for dir in ["projects/-w", "sessions", "skills", "agents"] {
        private(&state.join(".claude").join(dir))?;
    }
    for file in [".zshrc", ".claude/CLAUDE.md", ".claude/settings.json"] {
        let file = state.join(file);
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&file)
            .map_err(|err| format!("{}: {err}", file.display()))?;
    }
    let socket = run.join("ask");
    let listener = UnixListener::bind(&socket).map_err(|err| format!("the socket: {err}"))?;
    let program = std::env::current_exe().map_err(|err| err.to_string())?;
    let tools = run.join("bin");
    private(&tools)?;
    let failed = |err: std::io::Error| format!("{}: {err}", tools.display());
    fs::copy(&program, tools.join("koppi")).map_err(failed)?;
    for (name, text) in [("pass", PASS), ("tokenhub", TOKENHUB)] {
        let file = tools.join(name);
        fs::write(&file, text)
            .and_then(|()| fs::set_permissions(&file, fs::Permissions::from_mode(0o755)))
            .map_err(failed)?;
    }

    // What tyttyy looks for, see `show_session`.
    let sessions = run.join("sessions");
    let view = run.join("claude");
    private(&sessions)?;
    private(&view.join("sessions"))?;
    std::os::unix::fs::symlink(home.join(".claude/projects"), view.join("projects"))
        .map_err(|err| format!("{}: {err}", view.display()))?;

    let mut mounts = vec![
        Mount::new(&state, "/home/agent", true),
        Mount::new(&conversations, "/home/agent/.claude/projects/-w", true),
        Mount::new(&tools, TOOLS, false),
        // Two boxes of one project have the same numbers of processes.
        Mount::new(&sessions, "/home/agent/.claude/sessions", true),
        Mount::new(&socket, ASK, true),
        Mount::new(project, "/w", true),
    ];
    let settings = home.join(SETTINGS);
    fs::create_dir_all(&settings).map_err(|err| format!("{}: {err}", settings.display()))?;
    // Or an agent could give itself rights. A mount cannot be moved away.
    if project == home.join("dev/agents") {
        mounts.push(Mount::new(&settings, "/w/koppi", false));
    }
    mounts.extend(guard_git(project, "/w")?);
    // The rules and skills of the agents have no secrets.
    for path in [
        ".zshrc",
        ".claude/CLAUDE.md",
        ".claude/settings.json",
        ".claude/skills",
        ".claude/agents",
    ] {
        // Podman mounts the target of a link.
        if let Ok(real) = fs::canonicalize(home.join(path)) {
            mounts.push(Mount::new(&real, &format!("/home/agent/{path}"), false));
        }
    }
    let dev = home.join("dev");
    let mut names: Vec<(&str, bool)> = Vec::new();
    names.extend(rights.see.iter().map(|name| (name.as_str(), false)));
    names.extend(rights.change.iter().map(|name| (name.as_str(), true)));
    if !names.iter().any(|(name, _)| *name == "agents") {
        names.push(("agents", false));
    }
    for (name, writes) in names {
        let (path, to) = (dev.join(name), format!("/p/{name}"));
        // A link could lead to a place that the rights do not name.
        match fs::canonicalize(&path) {
            Ok(real) if real == path => mounts.push(Mount::new(&path, &to, writes)),
            Ok(_) => return Err(format!("rights: {name} is a link")),
            Err(_) => {
                if name != "agents" {
                    eprintln!("koppi: {name} is not on this computer");
                }
                continue;
            }
        }
        if name == "agents" && writes {
            mounts.push(Mount::new(&settings, "/p/agents/koppi", false));
        }
        if writes {
            mounts.extend(guard_git(&path, &to)?);
        }
    }

    // Never less than what the rights say: without KVM there is no box.
    let machine = is_machine(rights).then(machine).transpose()?;
    if let Some(machine) = &machine {
        mounts.push(Mount::new(&machine.dir, MACHINE, false));
    }

    let mut podman_command = Command::new("podman");
    let mut env: Vec<String> = std::env::vars_os()
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .filter(|name| is_shown(name))
        .collect();
    // Only for the box: podman itself needs its own HOME and PATH. None of these is a secret.
    let mut set = |name: &str, value: &str| env.push(format!("{name}={value}"));
    // The login that tokenhub made for this session.
    if let Some(dir) = std::env::var_os("CLAUDE_SECURESTORAGE_CONFIG_DIR") {
        let login = run.join("login");
        private(&login)?;
        let from = Path::new(&dir).join(".credentials.json");
        if from.exists() {
            fs::copy(&from, login.join(".credentials.json"))
                .map_err(|err| format!("the login: {err}"))?;
        }
        mounts.push(Mount::new(&login, "/run/koppi/login", true));
        set("CLAUDE_SECURESTORAGE_CONFIG_DIR", "/run/koppi/login");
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
    // A box has neither SSH nor a login: `git` outside looks at the repository and adds it.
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
        ("HOME", "/home/agent"),
        ("USER", "agent"),
        ("LOGNAME", "agent"),
        ("SHELL", "/usr/bin/zsh"),
    ] {
        set(name, value);
    }
    set(
        "PATH",
        &format!("{TOOLS}:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"),
    );
    // It would ask closed addresses all the time.
    set("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
    set(
        "KOPPI_BOX",
        project
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .as_ref(),
    );

    // The one that answers stays outside. This process becomes podman, so that signals, the
    // terminal and the exit code are those of the command.
    let container = format!("koppi-box-{own}");
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let log = logs.join(format!("{}-{own}.jsonl", now.unwrap_or_default().as_secs()));
    // An error in it shows here, and not in the one that answers.
    Log::new(&log, stops, Box::new(|| {}))?.event(
        "start",
        json!({
            "project": project_text, "box": own, "command": command,
            "runtime": if machine.is_some() { "vm" } else { "podman" },
        }),
    );
    let model = model_port().unwrap_or_default().to_string();
    Command::new(&program)
        .args([
            "box-answers",
            &std::process::id().to_string(),
            &project_text,
            &model,
            own,
            &log.to_string_lossy(),
        ])
        .stdin(Stdio::from(std::os::fd::OwnedFd::from(listener)))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|err| format!("the answers: {err}"))?;
    let tty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let ids = ids(run)?;
    podman_command
        // The name of the command, so that a terminal knows an agent. Podman does not use these.
        .arg0(command[0])
        .env("CLAUDE_CONFIG_DIR", &view)
        .env("TYTTYY_CONTROL", run.join(CONTROL))
        .args(podman(&container, ids, tty, &env, &mounts))
        .args(machine.as_ref().map(|_| "--device=/dev/kvm"))
        .arg(image()?)
        .args(machine.iter().flat_map(Machine::command))
        .args(["/run/koppi/bin/koppi", "box-inside"])
        .args([&ids.uid.to_string(), &ids.gid.to_string()])
        .arg(home)
        .arg(&model)
        .args(command);
    Err(format!("podman: {}", podman_command.exec()))
}

fn is_machine(rights: &Rights) -> bool {
    rights.runtime.last().is_some_and(|runtime| runtime == "vm")
}

/// Where the box has the files of [`Machine`].
const MACHINE: &str = "/run/koppi/vm";

/// A box in a virtual machine of its own, in the container: a hole in the kernel of the machine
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

/// That of this koppi, so that a box has the same programs. Else the newest one for this computer.
fn image() -> Result<String> {
    let host = fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    let of = |what: &[&str]| {
        let out = Command::new("podman").args(what).output().ok()?;
        let text = String::from_utf8(out.stdout).ok()?.trim().to_owned();
        (out.status.success() && !text.is_empty()).then_some(text)
    };
    let name = crate::plan::container(host.trim());
    let newest =
        crate::plan::newest_image(crate::plan::arch(std::env::consts::ARCH).unwrap_or("amd64"));
    of(&["container", "inspect", "--format={{.Image}}", &name])
        .or_else(|| of(&["image", "inspect", "--format={{.Id}}", &newest]))
        .ok_or_else(|| "there is no image of a koppi on this computer: koppi image build".into())
}

/// The settings and hooks of a repository name programs, and git runs them outside of the box too:
/// for the user, for `osmosis` and for `git-home`. So the box cannot change them. A mount of `.git`
/// itself keeps it from being replaced as a whole.
fn guard_git(project: &Path, to: &str) -> Result<Vec<Mount>> {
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
        return Ok(vec![Mount::new(&git, &format!("{to}/.git"), false)]);
    }
    let hooks = git.join("hooks");
    fs::create_dir_all(&hooks).map_err(|err| format!("{}: {err}", hooks.display()))?;
    let mut all = vec![
        Mount::new(&git, &format!("{to}/.git"), true),
        Mount::new(&hooks, &format!("{to}/.git/hooks"), false),
    ];
    for name in ["config", "config.worktree"] {
        let file = git.join(name);
        if !file.exists() {
            fs::write(&file, "").map_err(|err| format!("{}: {err}", file.display()))?;
        }
        all.push(Mount::new(&file, &format!("{to}/.git/{name}"), false));
    }
    Ok(all)
}

/// The port of the model on this computer: `tokenhub run` adds the login there. The box gets a
/// port with the same number.
fn model_port() -> Option<u16> {
    let url = std::env::var("ANTHROPIC_BASE_URL").ok()?;
    let rest = url.strip_prefix("http://127.0.0.1:")?;
    rest.split('/').next()?.parse().ok()
}

/// The first program in the box, as root: makes the user, starts the ports, and holds the command.
pub fn inside(uid: &str, gid: &str, home: &str, model: &str, command: &[&str]) -> Result<i32> {
    if !entry::is_machine() {
        return begin(uid, gid, home, model, command);
    }
    let code = entry::close_kernel().and_then(|()| begin(uid, gid, home, model, command));
    entry::stop_machine(code.unwrap_or_else(|err| {
        eprintln!("koppi: {err}");
        125
    }))
}

fn begin(uid: &str, gid: &str, home: &str, model: &str, command: &[&str]) -> Result<i32> {
    // Before anything of the agent runs: only the first one that asks for the log gets it.
    let mut trail = net::outside("trail").ok_or("there is no log")?;
    let mut answer = [0];
    trail
        .read_exact(&mut answer)
        .map_err(|err| format!("the log: {err}"))?;
    entry::prepare(START, &[uid, home])?;
    let number = |text: &str| text.parse::<u32>().map_err(|err| err.to_string());
    let mut ports = Command::new("/run/koppi/bin/koppi")
        .args(["box-ports", model])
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

pub fn ports(model: &str) -> Result<()> {
    net::listen(model.parse().ok().filter(|port| *port != 0))?;
    let mut out = std::io::stdout();
    out.write_all(b".")
        .and_then(|()| out.flush())
        .map_err(|err| err.to_string())?;
    loop {
        std::thread::park();
    }
}

/// The file is read for each question, so that a new right works at once.
fn rights_of(home: &Path, project: &str) -> Result<Rights> {
    let file = home.join(RIGHTS_FILE);
    let text = match fs::read_to_string(&file) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Rights::default()),
        other => other.map_err(|err| format!("{}: {err}", file.display()))?,
    };
    match below_dev(home, project) {
        Some(directory) => Rights::of(&text, &directory),
        None => Ok(Rights::default()),
    }
}

fn below_dev(home: &Path, project: &str) -> Option<String> {
    let inside = Path::new(project).strip_prefix(home.join("dev")).ok()?;
    Some(inside.to_string_lossy().into_owned())
}

/// The settings of Claude name all projects and their last questions: only this one goes in.
fn seed_claude(home: &Path, state: &Path) -> Result<()> {
    let to = state.join(".claude.json");
    let from = home.join(".claude.json");
    if to.exists() || !from.exists() {
        return Ok(());
    }
    let filter = "{hasCompletedOnboarding, lastOnboardingVersion, theme, installMethod, autoUpdates, \
                  projects: {\"/w\": {hasTrustDialogAccepted: true}}} | with_entries(select(.value != null))";
    let out = Command::new("jq")
        .arg(filter)
        .arg(&from)
        .output()
        .map_err(|err| format!("jq: {err}"))?;
    if !out.status.success() {
        return Err("the settings of Claude cannot be read".into());
    }
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&to);
    file.and_then(|mut file| file.write_all(&out.stdout))
        .map_err(|err| format!("{}: {err}", to.display()))
}

// --- questions and answers ---

/// Outside, one for each box: takes its questions and waits for the user. Ends with the box.
/// What the threads of the one that answers need.
struct Outside {
    dir: PathBuf,
    /// Of this box: gone at its end.
    run: PathBuf,
    project: String,
    model: u16,
    container: String,
    log: Arc<Log>,
    has_trail: AtomicBool,
    /// What the user gave to this box only.
    extra: Mutex<Rights>,
}

impl Outside {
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
            let directory = below_dev(&home, &self.project);
            let directory = directory.ok_or("only a project in ~/dev can have rights")?;
            return add_right(&home.join(RIGHTS_FILE), &directory, key, value);
        }
        let mut extra = self.extra.lock().map_err(|_| "the rights are broken")?;
        extra.push(key, value)
    }
}

fn stops(home: &Path) -> Result<Stops> {
    match fs::read_to_string(home.join(STOPS_FILE)) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Stops::default()),
        other => Stops::of(&other.map_err(|err| format!("stops: {err}"))?),
    }
}

fn kill(container: &str) {
    let _ = Command::new("podman")
        .args(["kill", container])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

pub fn answers(pid: &str, project: &str, model: &str, own: &str, log: &str) -> Result<()> {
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
    let container = format!("koppi-box-{own}");
    let dir = questions()?;
    let name = container.clone();
    let all = Arc::new(Outside {
        run: dir.join(own),
        dir,
        project: project.to_owned(),
        model: model.parse().unwrap_or(0),
        log: Arc::new(Log::new(
            Path::new(log),
            stops(&home()?)?,
            Box::new(move || kill(&name)),
        )?),
        container,
        has_trail: AtomicBool::new(false),
        extra: Mutex::default(),
    });
    let control = UnixListener::bind(all.run.join(CONTROL)).map_err(|err| err.to_string())?;
    {
        let all = all.clone();
        std::thread::spawn(move || {
            for stream in control.incoming().flatten() {
                let all = all.clone();
                std::thread::spawn(move || control_client(stream, &all));
            }
        });
    }
    let is_open = || {
        // The same number could belong to another program later.
        fs::read_to_string(format!("/proc/{pid}/comm"))
            .is_ok_and(|name| ["podman", "koppi"].contains(&name.trim()))
    };
    let mut looked = Instant::now();
    while is_open() {
        if looked.elapsed() > Duration::from_millis(700) {
            looked = Instant::now();
            show_session(&all.run, pid);
        }
        match listener.accept() {
            Ok((stream, _)) => {
                let all = all.clone();
                std::thread::spawn(move || client(stream, &all));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    // The terminal closed, but the container of podman goes on by itself.
    let _ = Command::new("podman")
        .args(["rm", "--force", "--ignore", "--time=2", &all.container])
        .stdout(Stdio::null())
        .status();
    all.log.event("end", json!({}));
    let _ = fs::remove_dir_all(&all.run);
    Ok(())
}

fn client(mut stream: UnixStream, all: &Arc<Outside>) -> Option<()> {
    let no =
        |mut stream: UnixStream, why: String| stream.write_all(format!("n{why}").as_bytes()).ok();
    let line = match read_line(&mut stream) {
        Ok(line) => line,
        Err(why) => return no(stream, why),
    };
    match line.split_once(' ').unwrap_or((&line, "")) {
        ("trail", "") => trail(stream, all),
        ("github", "") => github(stream, all),
        ("model", "") => match all.model {
            0 => no(stream, "there is no model".into()),
            port => match TcpStream::connect(("127.0.0.1", port)) {
                Ok(tcp) => {
                    stream.write_all(b"y").ok()?;
                    net::model(stream, tcp, &all.log)
                }
                Err(err) => no(stream, err.to_string()),
            },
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
            match answer(&mut stream, all, &line) {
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

/// `tyttyy` finds the conversation of Claude in `sessions/<pid>.json`, with the process that it
/// sees: that of podman. The one of the box has the number that Claude has there.
fn show_session(run: &Path, pid: &str) -> Option<()> {
    let files = fs::read_dir(run.join("sessions")).ok()?.flatten();
    let files = files.filter(|file| file.path().extension().is_some_and(|end| end == "json"));
    let newest = files.max_by_key(|file| file.metadata().and_then(|data| data.modified()).ok())?;
    // The box could put a link there.
    let mut options = fs::OpenOptions::new();
    let file = options
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(newest.path())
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
    let to = run.join("claude/sessions").join(format!("{pid}.json"));
    if fs::read_to_string(&to).is_ok_and(|old| old == own) {
        return Some(());
    }
    let new = to.with_extension("new");
    fs::write(&new, own)
        .and_then(|()| fs::rename(&new, &to))
        .ok()
}

/// The user, through a program outside such as pytty: one JSON line, and one as the answer.
fn control_client(mut stream: UnixStream, all: &Outside) -> Option<()> {
    let mut line = String::new();
    BufReader::new(stream.try_clone().ok()?)
        .take(16 << 10)
        .read_line(&mut line)
        .ok()?;
    let request: Value = serde_json::from_str(&line).unwrap_or_default();
    let done = control(&request, all).unwrap_or_else(|why| json!({ "error": why }));
    stream.write_all(format!("{done}\n").as_bytes()).ok()
}

fn control(request: &Value, all: &Outside) -> Result<Value> {
    let text = |key: &str| request[key].as_str().unwrap_or_default();
    let always = request["always"] == true;
    match text("do") {
        "state" => {
            // Waits until it is not what the other side knows.
            let wait = request["wait"].as_u64().unwrap_or(0).min(20_000);
            let until = Instant::now() + Duration::from_millis(wait);
            loop {
                let state = state(all)?;
                if state["is"].as_str() != Some(text("known")) || Instant::now() >= until {
                    return Ok(state);
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        "answer" => {
            let number = request["number"].as_u64().ok_or("which question?")?;
            let own = own_questions(all)
                .into_iter()
                .any(|each| each["number"] == number);
            if !own {
                return Err("this question does not wait any more".into());
            }
            say(&number.to_string(), request["yes"] == true, always)?;
            Ok(json!({ "done": true }))
        }
        "give" => {
            let (key, value) = (text("right"), text("what").trim());
            check_right(key, value)?;
            if !always && (key == "see" || key == "change") {
                return Err(
                    "a box sees another project from its next start: give it always".into(),
                );
            }
            all.give(key, value, always)?;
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
        "net" => value == "*" || net::target(value.trim_start_matches("*.")).is_some(),
        "repo" => git::repository(value).is_some(),
        "token" => lease(value).map(|_| true)?,
        "pass" => !value.is_empty() && check_name(value.trim_end_matches("/*")).is_ok(),
        "see" | "change" => home()?.join("dev").join(value).is_dir(),
        _ => false,
    };
    fine.then_some(()).ok_or_else(|| match key {
        "net" => "this is no address, such as example.org".into(),
        "repo" => "this is no repository, such as owner/name".into(),
        "see" | "change" => "this is no project below ~/dev".into(),
        _ => "this cannot be given".into(),
    })
}

fn own_questions(all: &Outside) -> Vec<Value> {
    let mut out = Vec::new();
    for (number, text) in waiting(&all.dir) {
        let mut lines = text.lines();
        let (Some(what), Some(_), Some(own)) = (lines.next(), lines.next(), lines.next()) else {
            continue;
        };
        if own == all.container
            && let Some((kind, what)) = question(what)
        {
            out.push(json!({ "number": number, "kind": kind, "what": what }));
        }
    }
    out
}

fn state(all: &Outside) -> Result<Value> {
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
    let state = json!({
        "project": below_dev(&home, &all.project),
        "repo": git::origin(Path::new(&all.project)),
        "questions": own_questions(all),
        "rights": rights,
        "wrong": wrong,
    });
    // The state is its own number: it is short, and a hash could be the same by accident.
    let is = state.to_string();
    let mut state = state;
    state["is"] = is.into();
    Ok(state)
}

/// Each program of the box, before it starts. Only the first process of the box gets this: it asks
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
    // The box ends with its first process. If it did not, it would be without a log.
    kill(&all.container);
    None
}

/// The repositories of GitHub for which the box has the login: that of the project, those of the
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
    let is_open = rights
        .net
        .iter()
        .any(|rule| net::opens(rule, "github.com", 443));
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
    if !rights.net.iter().any(|rule| net::opens(rule, &host, port)) {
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
    while bytes.len() < 400 && stream.read(&mut byte).map_err(failed)? == 1 && byte[0] != b'\n' {
        bytes.push(byte[0]);
    }
    String::from_utf8(bytes).map_err(|_| "this is not text".into())
}

fn answer(stream: &mut UnixStream, all: &Outside, text: &str) -> Result<Vec<u8>> {
    let (name, rest) = question(text).ok_or("this is no question")?;
    let home = home()?;
    if name == "net" {
        // A yes opens the place for this box, or for the directory.
        let (host, port) = net::target(rest).ok_or("this is no address")?;
        let rights = all.rights()?;
        if !rights.net.iter().any(|rule| net::opens(rule, &host, port)) {
            wait_for_yes(stream, all, name, rest)?;
            // With `always` it is in the file now.
            all.give("net", rest, false)?;
        }
        return Ok(format!("{host} is open\n").into_bytes());
    }
    let rights = all.rights()?;
    if name == "repo" {
        let repository = git::repository(rest).ok_or("this is no repository: owner/name")?;
        if !repositories(&home, &all.project, &rights).contains(&repository) {
            wait_for_yes(stream, all, name, &repository)?;
            all.give("repo", &repository, false)?;
        }
        return Ok(format!("{repository} is open\n").into_bytes());
    }
    let account = rights.account(rest);
    let (rest, command) = if name == "token" {
        (account.as_str(), lease(&account)?)
    } else {
        let own = fs::read_to_string(home.join(GIVES_FILE)).unwrap_or_default();
        // The lines of the user win.
        (rest, give(&format!("{GIVES}{own}"), name, rest)?)
    };
    if !rights.has(name, rest) {
        wait_for_yes(stream, all, name, rest)?;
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

fn wait_for_yes(stream: &mut UnixStream, all: &Outside, name: &str, rest: &str) -> Result<()> {
    let (number, file) = new_question(
        &all.dir,
        &format!("{name} {rest}\n{}\n{}\n", all.project, all.container),
    )?;
    let dir = &all.dir;
    let (yes, no) = (
        dir.join(format!("{number}.yes")),
        dir.join(format!("{number}.no")),
    );
    let start = Instant::now();
    let said = loop {
        // Also tells whether the one that asked is still there.
        if stream
            .write_all(if start.elapsed().as_secs() == 0 {
                b""
            } else {
                b"."
            })
            .is_err()
        {
            break Err("nobody waits for this any more".to_owned());
        }
        if yes.exists() {
            break Ok(());
        }
        if no.exists() {
            break Err("the user said no".to_owned());
        }
        if start.elapsed() > PATIENCE {
            break Err("nobody answered".to_owned());
        }
        if start.elapsed().as_millis() < 100 {
            let line = format!("?{number}\n");
            stream
                .write_all(line.as_bytes())
                .map_err(|err| err.to_string())?;
            std::thread::sleep(Duration::from_millis(100));
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    for file in [&file, &yes, &no] {
        let _ = fs::remove_file(file);
    }
    said
}

fn new_question(dir: &Path, text: &str) -> Result<(u32, PathBuf)> {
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
            return Ok((number, path));
        }
    }
    Err("there are too many questions".into())
}

/// Inside a box: prints the secret when the user says yes.
pub fn ask(words: &[&str]) -> Result<()> {
    let mut stream = net::way_out().map_err(|_| "this is not in a box")?;
    let failed = |err: std::io::Error| err.to_string();
    stream
        .write_all(format!("{}\n", words.join(" ")).as_bytes())
        .map_err(failed)?;
    let mut kind = [0];
    loop {
        if stream.read(&mut kind).map_err(failed)? == 0 {
            return Err("the box has no answers any more".into());
        }
        match kind[0] {
            b'?' => {
                let mut number = String::new();
                let mut byte = [0];
                while stream.read(&mut byte).map_err(failed)? == 1 && byte[0] != b'\n' {
                    number.push(byte[0] as char);
                }
                eprintln!("koppi: waiting for the user, outside of the box: koppi allow {number}");
            }
            b'.' => {}
            b'y' => {
                std::io::copy(&mut stream.take(LONGEST), &mut std::io::stdout()).map_err(failed)?;
                return Ok(());
            }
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
            Some((number, fs::read_to_string(file.path()).ok()?))
        })
        .collect();
    all.sort_unstable();
    all
}

/// Outside: shows the questions that wait.
pub fn asks() -> Result<()> {
    for (number, text) in waiting(&questions()?) {
        let mut lines = text.lines();
        let (what, project) = (lines.next().unwrap_or("?"), lines.next().unwrap_or("?"));
        println!("{number}\t{}\t{project}", what.trim());
    }
    Ok(())
}

/// Outside: the user answers the question `number`. `always`: the directory gets the right.
pub fn say(number: &str, yes: bool, always: bool) -> Result<()> {
    if Path::new(ASK).exists() {
        return Err("only the user can answer, outside of the box".into());
    }
    let dir = questions()?;
    let number: u32 = number.parse().map_err(|_| "which number? See koppi asks")?;
    let text = fs::read_to_string(dir.join(format!("{number}.ask")))
        .map_err(|_| format!("there is no question {number}: see koppi asks"))?;
    if always {
        let mut lines = text.lines();
        let (name, rest) = lines
            .next()
            .and_then(question)
            .ok_or("this is no question")?;
        let home = home()?;
        let directory = below_dev(&home, lines.next().unwrap_or_default());
        let directory = directory.ok_or("only a project in ~/dev can have rights")?;
        let (key, value) = match name {
            "pass" | "net" | "token" | "repo" => (name, rest),
            _ => ("give", name),
        };
        add_right(&home.join(RIGHTS_FILE), &directory, key, value)?;
        println!("{directory} always gets {name} {rest}");
    }
    let path = dir.join(format!("{number}.{}", if yes { "yes" } else { "no" }));
    fs::write(&path, "").map_err(|err| err.to_string())
}

/// Outside: the log of the newest box of the project of this directory, or of `project`.
pub fn log(project: Option<&str>, follow: bool) -> Result<()> {
    let project = match project {
        Some(path) => home()?.join("dev").join(path),
        None => std::env::current_dir().map_err(|err| err.to_string())?,
    };
    let project =
        fs::canonicalize(&project).map_err(|err| format!("{}: {err}", project.display()))?;
    let dir = home()?
        .join(".local/state/koppi/log")
        .join(claude_name(&project.to_string_lossy()));
    let newest = fs::read_dir(&dir)
        .ok()
        .and_then(|all| all.flatten().map(|file| file.path()).max());
    let newest = newest.ok_or("no box has run here")?;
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

/// The names of the boxes that run, one on a line.
pub fn boxes() -> Result<()> {
    let done = Command::new("podman")
        .args([
            "ps",
            "--filter=name=^koppi-box-",
            "--format={{.Names}}  {{.Status}}",
        ])
        .status();
    done.map(|_| ()).map_err(|err| format!("podman: {err}"))
}

/// Ends one box, or `all`.
pub fn stop(name: &str) -> Result<()> {
    let filter = if name == "all" { "koppi-box-" } else { name };
    if !filter.starts_with("koppi-box-") {
        return Err("which box? See koppi boxes".into());
    }
    let out = Command::new("podman")
        .args(["ps", "--filter=name=^koppi-box-", "--format={{.Names}}"])
        .output()
        .map_err(|err| format!("podman: {err}"))?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let boxes = text.lines().filter(|each| name == "all" || *each == name);
    let count = boxes.map(kill).count();
    if count == 0 && name != "all" {
        return Err("this box does not run: see koppi boxes".into());
    }
    Ok(())
}

fn add_right(file: &Path, directory: &str, key: &str, value: &str) -> Result<()> {
    let failed = |err: std::io::Error| format!("{}: {err}", file.display());
    let text = if file.exists() {
        fs::read_to_string(file).map_err(failed)?
    } else {
        String::new()
    };
    let text = rights::add(&text, directory, key, value)?;
    let new = file.with_extension("new");
    fs::create_dir_all(file.parent().unwrap_or(file)).map_err(failed)?;
    fs::write(&new, text)
        .and_then(|()| fs::rename(&new, file))
        .map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_box_names_all_that_it_shows() {
        let mounts = [
            Mount::new(Path::new("/home/me/dev/one"), "/w", true),
            Mount::new(
                Path::new("/home/me/dev/one/.git/config"),
                "/w/.git/config",
                false,
            ),
            Mount::new(Path::new("/home/me/dev/two"), "/p/two", false),
        ];
        let args = podman(
            "koppi-box-1",
            Ids {
                uid: 1000,
                gid: 1000,
                uids: 65536,
                gids: 65536,
            },
            false,
            &["ANTHROPIC_API_KEY".to_owned()],
            &mounts,
        );
        let volumes: Vec<_> = args
            .iter()
            .filter(|arg| arg.starts_with("--volume"))
            .collect();
        assert_eq!(
            volumes,
            [
                "--volume=/home/me/dev/one:/w:rw",
                "--volume=/home/me/dev/one/.git/config:/w/.git/config:ro",
                "--volume=/home/me/dev/two:/p/two:ro",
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
    fn a_box_is_for_one_project() {
        let check = |project: &str| check_project("/home/me", project).is_ok();
        assert!(check("/home/me/dev/one") && check("/home/me/dev/company/two"));
        for wrong in [
            "/home/me",
            "/home/me/dev",
            "/home/me/.ssh",
            "/home/me/.config/x",
            "/etc",
            "/home/me2",
        ] {
            assert!(!check(wrong), "{wrong}");
        }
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
        const OWN: &str = "pass = pass show -- {}\ngithub = tokenhub lease google --print-token\n";
        let words = |name, rest| give(OWN, name, rest);
        assert_eq!(
            words("pass", "shop/my key").unwrap(),
            ["pass", "show", "--", "shop/my key"]
        );
        assert_eq!(
            words("github", "").unwrap().last().unwrap(),
            "--print-token"
        );
        for (name, rest) in [
            ("pass", ""),
            ("github", "other"),
            ("ssh", "x"),
            ("pass", "--help"),
            ("pass", "../x"),
            ("pass", "a;b"),
            ("pass", "$(id)"),
        ] {
            assert!(words(name, rest).is_err(), "{name} {rest}");
        }
        let own = format!("{OWN}# pass = old {{}}\npass = gopass show {{}}\n");
        assert_eq!(give(&own, "pass", "a").unwrap(), ["gopass", "show", "a"]);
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
            &"x".repeat(301),
        ] {
            assert_eq!(question(wrong), None);
        }
    }
}
