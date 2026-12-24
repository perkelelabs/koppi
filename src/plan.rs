//! Pure logic: the registry of petis, and the command lines that peti runs. Nothing here
//! starts a program or touches a file.

/// The host name of the machine that peti runs on.
pub const LOCAL: &str = "local";

/// The user of a host, who owns the petis there and is the user inside them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct User {
    pub name: String,
    pub uid: u32,
    pub home: String,
}

impl User {
    /// The answer of [`user_query`].
    pub fn parse(text: &str) -> Option<Self> {
        let mut fields = text.trim().split('\t');
        let user = Self {
            name: fields.next()?.to_owned(),
            uid: fields.next()?.parse().ok()?,
            home: fields.next()?.to_owned(),
        };
        (!user.name.is_empty() && user.uid != 0 && user.home.starts_with('/')).then_some(user)
    }
}

pub fn user_query() -> Vec<String> {
    args(&[
        "sh",
        "-c",
        r#"printf '%s\t%s\t%s\n' "$(id -un)" "$(id -u)" "$HOME""#,
    ])
}

/// Which host each peti is on. The file has one `<name>\t<host>` line for each peti.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Registry(Vec<(String, String)>);

impl Registry {
    pub fn parse(text: &str) -> Self {
        let line = |line: &str| {
            let (name, host) = line.split_once('\t')?;
            Some((name.to_owned(), host.trim().to_owned()))
        };
        Self(text.lines().filter_map(line).collect())
    }

    pub fn to_text(&self) -> String {
        self.0.iter().map(|(n, h)| format!("{n}\t{h}\n")).collect()
    }

    pub fn host(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, h)| h.as_str())
    }

    pub fn set(&mut self, name: &str, host: &str) {
        match self.0.iter_mut().find(|(n, _)| n == name) {
            Some(entry) => entry.1 = host.to_owned(),
            None => self.0.push((name.to_owned(), host.to_owned())),
        }
    }

    pub fn remove(&mut self, name: &str) {
        self.0.retain(|(n, _)| n != name);
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(n, h)| (n.as_str(), h.as_str()))
    }
}

/// A name that is safe in container names, image names and host names.
pub fn valid_name(name: &str) -> bool {
    let ok = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    (1..=32).contains(&name.len()) && name.chars().all(ok) && !name.starts_with('-')
}

/// An ssh target can never be read as an option of ssh.
pub fn valid_host(host: &str) -> bool {
    !host.is_empty() && !host.starts_with('-') && !host.chars().any(|c| c.is_whitespace())
}

pub fn container(name: &str) -> String {
    format!("peti-{name}")
}

pub fn image(name: &str, tag: &str) -> String {
    format!("localhost/peti-{name}:{tag}")
}

/// The first image. Its tag comes from its recipe: a changed recipe makes a new image.
pub fn base_image(recipe: &str) -> String {
    let fnv = |hash: u64, byte: u8| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    let hash = recipe.bytes().fold(0xcbf2_9ce4_8422_2325, fnv);
    format!("localhost/peti-base:{hash:016x}")
}

pub fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|&word| word.to_owned()).collect()
}

/// `word` for a POSIX shell. ssh joins its arguments with spaces and gives them to a shell.
pub fn quote(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        return word.to_owned();
    }
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// `command` as it runs on `host`.
pub fn on_host(host: &str, tty: bool, command: &[String]) -> Vec<String> {
    if host == LOCAL {
        return command.to_vec();
    }
    let mut line = args(&[
        "ssh",
        "-o",
        "ServerAliveInterval=5",
        "-o",
        "ConnectTimeout=15",
    ]);
    line.extend(args(if tty {
        &["-t"]
    } else {
        &["-T", "-o", "BatchMode=yes"]
    }));
    line.push(host.to_owned());
    line.push("--".to_owned());
    line.push(
        command
            .iter()
            .map(|w| quote(w))
            .collect::<Vec<_>>()
            .join(" "),
    );
    line
}

/// `podman create` for a peti from `image`.
pub fn create(name: &str, image: &str, user: &User) -> Vec<String> {
    let User { uid, home, .. } = user;
    let mut line = args(&["podman", "create", "--pull=never", "--systemd=always"]);
    line.extend([
        format!("--name={}", container(name)),
        format!("--hostname={name}"),
        "--label=peti=1".to_owned(),
        // The user has the same uid on both sides, and systemd still starts as root.
        "--userns=keep-id".to_owned(),
        "--user=0:0".to_owned(),
        // As on a computer: one localhost for all tabs, no limit on processes.
        "--network=host".to_owned(),
        "--pids-limit=-1".to_owned(),
        "--shm-size=4g".to_owned(),
        "--security-opt=label=disable".to_owned(),
        // Debuggers and the sandboxes of browsers and agents.
        "--cap-add=SYS_PTRACE".to_owned(),
        "--security-opt=seccomp=unconfined".to_owned(),
        "--tz=local".to_owned(),
        "--stop-timeout=30".to_owned(),
        format!("--volume={home}:{home}"),
        // Sibling containers instead of nested ones. Their mounts work, because the home has
        // the same path here and on the host.
        format!("--volume=/run/user/{uid}/podman:/run/peti-podman"),
        image.to_owned(),
    ]);
    line
}

/// The environment of each program that peti starts inside.
fn environment(user: &User) -> Vec<String> {
    let User { name, uid, home } = user;
    [
        format!("HOME={home}"),
        format!("USER={name}"),
        format!("LOGNAME={name}"),
        "SHELL=/usr/bin/zsh".to_owned(),
        "LANG=en_US.UTF-8".to_owned(),
        format!("XDG_RUNTIME_DIR=/run/user/{uid}"),
        "CONTAINER_HOST=unix:///run/peti-podman/podman.sock".to_owned(),
        // Not in the home: two petis, or a peti and its host, can share one home, and each
        // has its own sessions.
        "TYTTYY_STATE_DIR=/var/lib/peti/tyttyy".to_owned(),
        format!(
            "PATH={home}/.local/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
        ),
    ]
    .iter()
    .map(|var| format!("--env={var}"))
    .collect()
}

/// `podman exec` of `command` in the peti as its user.
pub fn exec(name: &str, user: &User, tty: bool, command: &[String]) -> Vec<String> {
    let mut line = args(&["podman", "exec", "--interactive"]);
    if tty {
        line.push("--tty".to_owned());
        line.push("--env=TERM".to_owned());
    }
    line.push(format!("--user={}", user.uid));
    line.push(format!("--workdir={}", user.home));
    line.extend(environment(user));
    line.push(container(name));
    line.extend(command.iter().cloned());
    line
}

/// The first commands in a new peti, as root: what depends on the user.
///
/// The systemd of the user does not read units from the home. The home can be that of a
/// computer in use, and its services (a token server, a bot) must not run a second time.
pub fn prepare(name: &str, user: &User) -> Vec<String> {
    let script = format!(
        r#"set -e
install -d -o {uid} -g {uid} -m 700 /var/lib/peti /var/lib/peti/tyttyy
grep -q TYTTYY_STATE_DIR /etc/environment 2>/dev/null || cat >> /etc/environment <<END
CONTAINER_HOST=unix:///run/peti-podman/podman.sock
TYTTYY_STATE_DIR=/var/lib/peti/tyttyy
END
systemctl start user@{uid}.service"#,
        uid = user.uid
    );
    let mut line = args(&["podman", "exec", "--user=0"]);
    line.push(container(name));
    line.extend(["sh".to_owned(), "-c".to_owned(), script]);
    line
}

/// Starts the peti when its host starts. Not `podman-restart.service`: that one also starts
/// each other container of the user that has a restart policy.
pub fn enable_at_boot(name: &str) -> Vec<String> {
    let container = container(name);
    let script = format!(
        r#"set -e
units="${{XDG_CONFIG_HOME:-$HOME/.config}}/systemd/user"
mkdir -p "$units"
cat > "$units/{container}.service" <<END
[Unit]
Description=peti {name}

[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/bin/podman start {container}
ExecStop=/usr/bin/podman stop {container}

[Install]
WantedBy=default.target
END
systemctl --user daemon-reload
systemctl --user enable --quiet {container}.service"#
    );
    vec!["sh".to_owned(), "-c".to_owned(), script]
}

pub fn disable_at_boot(name: &str) -> Vec<String> {
    let container = container(name);
    let script = format!(
        r#"units="${{XDG_CONFIG_HOME:-$HOME/.config}}/systemd/user"
test -e "$units/{container}.service" || exit 0
systemctl --user disable --quiet {container}.service
rm "$units/{container}.service"
systemctl --user daemon-reload"#
    );
    vec!["sh".to_owned(), "-c".to_owned(), script]
}

pub fn build(image: &str, user: &User) -> Vec<String> {
    let mut line = args(&["podman", "build", "--tag", image]);
    line.push(format!("--build-arg=PETI_USER={}", user.name));
    line.push(format!("--build-arg=PETI_UID={}", user.uid));
    line.push(format!("--build-arg=PETI_HOME={}", user.home));
    line.push("-".to_owned());
    line
}

/// The directory with the layers of a peti, below the home of each host.
pub fn layers(name: &str) -> String {
    format!(".cache/peti/layers/{name}")
}

/// Puts the layers of `image` in [`layers`], next to those of earlier moves.
pub fn save_layers(name: &str, image: &str) -> Vec<String> {
    let dir = layers(name);
    let script = format!(
        r#"set -e; cd; mkdir -p {dir}; rm -f {dir}/index.json
podman push --quiet --compress=false {image} oci:"$HOME"/{dir}:moved"#
    );
    vec!["sh".to_owned(), "-c".to_owned(), script]
}

pub fn load_layers(name: &str) -> Vec<String> {
    let (dir, moved) = (layers(name), image(name, "moved"));
    let script = format!(
        r#"set -e; id=$(podman pull --quiet oci:"$HOME"/{dir}:moved); podman tag "$id" {moved}
podman untag docker.io/library/moved:latest 2>/dev/null || true"#
    );
    vec!["sh".to_owned(), "-c".to_owned(), script]
}

/// `None` when no side is this computer: rsync cannot do that.
pub fn copy_layers(dir: &str, source: &str, target: &str) -> Option<Vec<String>> {
    let place = |host: &str| match host {
        LOCAL => format!("{dir}/"),
        host => format!("{host}:{dir}/"),
    };
    if source != LOCAL && target != LOCAL {
        return None;
    }
    let (from, to) = (place(source), place(target));
    let script = r#"cd; exec rsync -a --mkpath --partial --compress --compress-choice=zstd -e "ssh -o BatchMode=yes" "$1" "$2""#;
    Some(args(&["sh", "-c", script, "peti", &from, &to]))
}

/// The saves to remove: all but the newest `keep`. A tag of a save is a time, so the order
/// of the names is the order of the saves.
pub fn old_saves(tags: &[String], keep: usize) -> Vec<String> {
    let save = |tag: &&String| tag.len() == 15 && tag.starts_with("20");
    let mut saves: Vec<String> = tags.iter().filter(save).cloned().collect();
    saves.sort();
    saves.truncate(saves.len().saturating_sub(keep));
    saves
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user() -> User {
        User::parse("user\t1000\t/home/user\n").unwrap()
    }

    #[test]
    fn a_user_needs_a_name_a_uid_and_a_home_and_is_not_root() {
        assert_eq!(user().uid, 1000);
        for bad in [
            "",
            "root\t0\t/root",
            "user\tx\t/home/user",
            "user\t1000\t",
            "\t1\t/h",
        ] {
            assert_eq!(User::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_registry_keeps_one_host_for_each_name() {
        let mut registry = Registry::parse("main\tlocal\nbad line\nlab\tmy-host\n");
        registry.set("main", "my-host");
        registry.set("new", "local");
        assert_eq!(registry.host("main"), Some("my-host"));
        assert_eq!(registry.host("none"), None);
        registry.remove("lab");
        assert_eq!(registry.to_text(), "main\tmy-host\nnew\tlocal\n");
        assert_eq!(Registry::parse(&registry.to_text()), registry);
    }

    #[test]
    fn names_and_hosts_cannot_be_options_or_shell() {
        assert!(valid_name("main") && valid_name("esox-2"));
        for bad in ["", "-x", "Main", "a b", "a/b", "a;b", &"x".repeat(33)] {
            assert!(!valid_name(bad), "{bad:?}");
        }
        assert!(valid_host("user@my-host"));
        assert!(!valid_host("-oProxyCommand=x") && !valid_host("a b") && !valid_host(""));
    }

    #[test]
    fn a_remote_command_reaches_the_program_word_by_word() {
        assert_eq!(
            on_host(LOCAL, false, &args(&["a", "b c"])),
            args(&["a", "b c"])
        );
        let line = on_host("h", false, &args(&["echo", "it's $HOME", "", "a=b"]));
        assert_eq!(line.last().unwrap(), r"echo 'it'\''s $HOME' '' a=b");
        assert!(line.contains(&"BatchMode=yes".to_owned()));
        assert!(on_host("h", true, &args(&["x"])).contains(&"-t".to_owned()));
    }

    #[test]
    fn a_peti_has_the_home_at_the_same_path_and_its_own_session_directory() {
        let create = create("main", "img", &user());
        assert!(create.contains(&"--volume=/home/user:/home/user".to_owned()));
        assert_eq!(create.last().unwrap(), "img");
        let exec = exec("main", &user(), false, &args(&["tyttyy", "serve"]));
        assert!(
            !exec.contains(&"--tty".to_owned()),
            "a pty would change the protocol bytes"
        );
        assert!(exec.contains(&"--env=TYTTYY_STATE_DIR=/var/lib/peti/tyttyy".to_owned()));
        assert_eq!(
            exec[exec.len() - 3..],
            args(&["peti-main", "tyttyy", "serve"])
        );
    }

    #[test]
    fn a_peti_starts_nothing_but_itself_on_its_host() {
        assert!(
            !create("main", "img", &user())
                .iter()
                .any(|a| a.contains("restart"))
        );
        let unit = enable_at_boot("main").pop().unwrap();
        assert!(unit.contains("ExecStart=/usr/bin/podman start peti-main\n"));
        assert!(!unit.contains("podman-restart"));
    }

    #[test]
    fn layers_go_straight_only_when_one_side_is_here() {
        let copy = copy_layers("d", LOCAL, "far").unwrap();
        assert_eq!(copy[4..], args(&["d/", "far:d/"]));
        let copy = copy_layers("d", "far", LOCAL).unwrap();
        assert_eq!(copy[4..], args(&["far:d/", "d/"]));
        assert_eq!(copy_layers("d", "far", "other"), None);
    }

    #[test]
    fn only_the_oldest_saves_go_and_never_another_tag() {
        let tags = args(&[
            "latest",
            "20261223-010000",
            "20261221-010000",
            "20261222-010000",
        ]);
        assert_eq!(old_saves(&tags, 2), args(&["20261221-010000"]));
        assert!(old_saves(&tags, 5).is_empty());
    }
}
