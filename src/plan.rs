//! Pure logic: the registry of koppis, and the command lines that koppi runs. Nothing here
//! starts a program or touches a file.

/// The host name of the machine that koppi runs on.
pub const LOCAL: &str = "local";

/// The user of a host, who owns the koppis there and is the user inside them.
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

/// Which host each koppi is on. The file has one `<name>\t<host>` line for each koppi.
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
    format!("koppi-{name}")
}

/// The image that `koppi rebuild` checked and that waits for its swap.
pub fn next_image(name: &str) -> String {
    format!("localhost/koppi/next:{name}")
}

/// The name of the image of a recipe. The same recipe for the same user and CPU has the same
/// name on each host, so an image that was sent there is found and not built again.
pub fn recipe_image(kind: &str, arch: &str, hash: &str) -> String {
    format!("localhost/koppi/{kind}:{arch}-{hash}")
}

/// The newest image for a CPU.
pub fn newest_image(arch: &str) -> String {
    format!("localhost/koppi/recipe:{arch}")
}

/// The image of `koppi image build`, in which koppis run. It is not one of a machine.
pub fn agent_image(arch: &str) -> String {
    format!("localhost/koppi/agent:{arch}")
}

/// The part of [`agent_image`] that koppi brings.
pub fn agent_base(arch: &str) -> String {
    format!("localhost/koppi/agent-base:{arch}")
}

/// Removes the images that lost their name in a build, unless a container has them.
pub fn prune() -> Vec<String> {
    shell(format!(
        "{ENGINE}\n\"$engine\" image prune --force --filter label=koppi.recipe"
    ))
}

pub fn hash(parts: &[&[u8]]) -> String {
    let fnv = |hash: u64, byte: &u8| (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
    // The length keeps the border between two parts.
    let hash = parts.iter().fold(0xcbf2_9ce4_8422_2325, |hash, part| {
        let hash = part.len().to_le_bytes().iter().fold(hash, fnv);
        part.iter().fold(hash, fnv)
    });
    format!("{hash:016x}")
}

/// The name of a CPU in images, from that of `uname -m` or itself.
pub fn arch(name: &str) -> Option<&'static str> {
    match name.trim() {
        "x86_64" | "amd64" => Some("amd64"),
        "aarch64" | "arm64" => Some("arm64"),
        _ => None,
    }
}

/// A tar archive of `(path, is a program, content)`. A path has at most 100 bytes.
pub fn tar(files: &[(&str, bool, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (path, program, content) in files {
        let mut header = [0u8; 512];
        let mut put = |at: usize, text: &str| {
            header[at..at + text.len()].copy_from_slice(text.as_bytes());
        };
        put(0, path);
        put(100, if *program { "0000755" } else { "0000644" });
        put(108, "0000000");
        put(116, "0000000");
        put(124, &format!("{:011o}", content.len()));
        put(136, "00000000000");
        put(148, "        ");
        put(156, "0");
        put(257, "ustar\x0000");
        let sum: u32 = header.iter().map(|&byte| u32::from(byte)).sum();
        header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        out.extend_from_slice(&header);
        out.extend_from_slice(content);
        out.resize(out.len().next_multiple_of(512), 0);
    }
    out.resize(out.len() + 1024, 0);
    out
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

/// `podman create` of the container `container` for the koppi `name` from `image`.
pub fn create(name: &str, container: &str, image: &str, user: &User) -> Vec<String> {
    let User { uid, home, .. } = user;
    let mut line = args(&["podman", "create", "--pull=never", "--systemd=always"]);
    line.extend([
        format!("--name={container}"),
        format!("--hostname={name}"),
        "--label=koppi=1".to_owned(),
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
        format!("--volume=/run/user/{uid}/podman:/run/koppi-podman"),
        // For tailscaled of the host. Its own directory is a new one after each restart, and it
        // may come after the koppi.
        "--volume=/run:/run/koppi-host:ro".to_owned(),
        // USB devices that come and go, such as those that ubik brings. The rights are those of
        // the user on the host.
        "--volume=/dev:/run/koppi-dev".to_owned(),
        // Programs come from the recipe, and those of the home can be for another CPU. This
        // directory belongs to the container and goes with it.
        format!("--volume={home}/.local/bin"),
        image.to_owned(),
    ]);
    line
}

/// The environment of each program that koppi starts inside.
fn environment(user: &User) -> Vec<String> {
    let User { name, uid, home } = user;
    [
        format!("HOME={home}"),
        format!("USER={name}"),
        format!("LOGNAME={name}"),
        "SHELL=/usr/bin/zsh".to_owned(),
        "LANG=en_US.UTF-8".to_owned(),
        format!("XDG_RUNTIME_DIR=/run/user/{uid}"),
        "CONTAINER_HOST=unix:///run/koppi-podman/podman.sock".to_owned(),
        // Not in the home: two koppis, or a koppi and its host, can share one home, and each
        // has its own sessions.
        "TYTTYY_STATE_DIR=/var/lib/koppi/tyttyy".to_owned(),
        format!(
            "PATH={home}/.local/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"
        ),
    ]
    .iter()
    .map(|var| format!("--env={var}"))
    .collect()
}

/// `podman exec` of `command` in the koppi as its user.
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

/// Starts the koppi when its host starts. Not `podman-restart.service`: that one also starts
/// each other container of the user that has a restart policy.
pub fn enable_at_boot(name: &str) -> Vec<String> {
    let container = container(name);
    let script = format!(
        r#"set -e
units="${{XDG_CONFIG_HOME:-$HOME/.config}}/systemd/user"
mkdir -p "$units"
cat > "$units/{container}.service" <<END
[Unit]
Description=koppi {name}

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

fn shell(script: String) -> Vec<String> {
    vec!["sh".to_owned(), "-c".to_owned(), script]
}

/// `docker` on a host without podman, such as a Mac, where a login over ssh has a short PATH.
const ENGINE: &str = r#"PATH="$PATH:/opt/homebrew/bin:/usr/local/bin"
engine=$(command -v podman || command -v docker) || { echo "no podman or docker" >&2; exit 1; }"#;

/// What a build is for.
pub struct Build<'a> {
    pub user: &'a User,
    pub arch: &'a str,
    pub hash: &'a str,
    pub day: &'a str,
}

/// Builds `image` from the directory that comes as a tar archive on stdin.
pub fn build(image: &str, base: Option<&str>, build: &Build) -> Vec<String> {
    let User { name, uid, home } = build.user;
    let mut options = vec![
        format!("--platform=linux/{}", build.arch),
        format!("--tag={image}"),
        format!("--build-arg=KOPPI_USER={name}"),
        format!("--build-arg=KOPPI_UID={uid}"),
        format!("--build-arg=KOPPI_HOME={home}"),
        format!("--build-arg=KOPPI_DAY={}", build.day),
        format!("--label=koppi.recipe={}", build.hash),
        format!("--label=koppi.user={name}"),
        format!("--label=koppi.uid={uid}"),
        format!("--label=koppi.home={home}"),
    ];
    options.extend(base.map(|base| format!("--build-arg=KOPPI_BASE={base}")));
    let options: Vec<String> = options.iter().map(|option| quote(option)).collect();
    shell(format!(
        r#"set -e; {ENGINE}
dir=$(mktemp -d); trap 'rm -rf "$dir"' EXIT; tar -x -C "$dir"
"$engine" build {} --file "$dir/Containerfile" "$dir" >&2"#,
        options.join(" ")
    ))
}

/// Removes the images of older recipes and builds. Those of a container stay, and so do those that
/// wait for a swap: podman lists each name of an image that has one name in the filter.
pub fn tidy(keep: &[String]) -> Vec<String> {
    let keep: Vec<String> = keep.iter().map(|name| format!("-e {name}")).collect();
    shell(format!(
        r#"podman images --filter reference=localhost/koppi/recipe --filter reference=localhost/koppi/base \
  --format '{{{{.Repository}}}}:{{{{.Tag}}}}' | grep -E '^localhost/koppi/(recipe|base):' | grep -vxF {} | while read -r name; do
  podman untag "$name" "$name"
done
podman image prune --force --filter label=koppi.recipe"#,
        keep.join(" ")
    ))
}

/// Recipe, user, uid and home of an image.
pub fn labels(image: &str) -> Vec<String> {
    let label = |name| format!("{{{{index .Config.Labels \"koppi.{name}\"}}}}");
    let format = ["recipe", "user", "uid", "home"].map(label).join("\t");
    shell(format!(
        "{ENGINE}\n\"$engine\" image inspect --format '{format}' {image}"
    ))
}

pub fn has_image(image: &str) -> Vec<String> {
    shell(format!(
        "{ENGINE}\n\"$engine\" image inspect {image} >/dev/null"
    ))
}

pub fn tag(image: &str, name: &str) -> Vec<String> {
    shell(format!("{ENGINE}\n\"$engine\" tag {image} {name}"))
}

/// The image on stdout, for [`load`] on another host.
pub fn save(image: &str) -> Vec<String> {
    shell(format!(
        "{ENGINE}\n\"$engine\" save {image} | zstd -q -T0 -3"
    ))
}

pub fn load() -> Vec<String> {
    shell(format!("{ENGINE}\nzstd -q -d | \"$engine\" load >&2"))
}

/// The files of the image on stdout, as one archive without layers.
pub fn export(image: &str) -> Vec<String> {
    shell(format!(
        r#"set -e; {ENGINE}
id=$("$engine" create {image} true); trap '"$engine" rm "$id" >/dev/null' EXIT
"$engine" export "$id" | zstd -q -T0 -19"#
    ))
}

/// A session of tyttyy in a koppi.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub id: String,
    running: bool,
    status: String,
    foreground: String,
    pub title: String,
}

/// The sessions of a koppi, one on each line for [`Session::parse`].
pub fn sessions_query() -> Vec<String> {
    shell(
        r#"list=$(tyttyy list --json) && printf '%s' "$list" | jq -r '.[] | [.id,
(if .state == "running" then "running" else "ended" end), .status // "", .foreground_process // "",
(.title // "" | if . == "" then "-" else . end)] | @tsv'"#
            .to_owned(),
    )
}

impl Session {
    pub fn parse(line: &str) -> Option<Self> {
        let mut fields = line.split('\t');
        let mut next = || fields.next().map(str::to_owned);
        Some(Self {
            id: next()?,
            running: next()? == "running",
            status: next()?,
            foreground: next()?,
            title: next()?,
        })
    }

    pub fn runs(&self) -> bool {
        self.running
    }

    /// Would a swap now interrupt something? An agent says so itself. Without a report, a shell that
    /// waits for a command does nothing, and all else may do something.
    pub fn works(&self) -> bool {
        let shell = ["sh", "bash", "zsh", "fish", "dash", "nu"];
        let at_prompt = shell.contains(&self.foreground.trim_start_matches('-'));
        self.running
            && match self.status.as_str() {
                "" => !at_prompt,
                status => status == "working",
            }
    }

    pub fn describe(&self) -> String {
        let what = match (self.status.as_str(), self.foreground.as_str()) {
            ("", "") => "no report",
            ("", foreground) => foreground,
            (status, _) => status,
        };
        format!("{} {what}: {}", self.id, self.title)
    }
}

/// A shell function `ready <container>`: waits until systemd of the user and tyttyy answer.
fn ready(user: &User) -> String {
    let words = |line: Vec<String>| line.iter().map(|w| quote(w)).collect::<Vec<_>>().join(" ");
    let exec = words(environment(user));
    let inside = quote(r#"test -S "$XDG_RUNTIME_DIR/systemd/private" && tyttyy list --json"#);
    format!(
        r#"ready() {{
  n=0
  until podman exec --user={} {exec} "$1" sh -c {inside} >/dev/null 2>&1; do
    n=$((n + 1)); [ $n -lt 90 ] || return 1; sleep 0.5
  done
}}"#,
        user.uid
    )
}

/// Runs `script` as a unit of the host, to its end also when the connection breaks: a koppi that is
/// stopped and not yet started again must not stay so. It writes nothing before the end.
/// `KillMode`: conmon of the new container starts in this unit and must outlive it.
fn to_the_end(script: String) -> Vec<String> {
    let mut line = args(&[
        "systemd-run",
        "--user",
        "--quiet",
        "--wait",
        "--collect",
        "--pipe",
        "--property=KillMode=process",
    ]);
    line.extend(shell(script));
    line
}

/// Stops the koppi and starts `image` in its place. The old container stays as `koppi-<name>-old`,
/// and comes back when the new one does not start.
pub fn swap(name: &str, image: &str, user: &User) -> Vec<String> {
    let c = container(name);
    let create = create(name, &format!("{c}-new"), image, user);
    let create: Vec<String> = create.iter().map(|word| quote(word)).collect();
    to_the_end(format!(
        r#"{ready}
podman container exists {c}-new && podman rm -f -v {c}-new >/dev/null
error=$({create} 2>&1 >/dev/null) || {{ echo "$error" >&2; exit 1; }}
if podman container exists {c}-old; then
  image=$(podman inspect --format '{{{{.Image}}}}' {c}-old)
  podman rm -f -v {c}-old >/dev/null 2>&1
  podman rmi "$image" >/dev/null 2>&1
fi
podman stop {c} >/dev/null 2>&1
podman rename {c} {c}-old || {{ podman start {c} >/dev/null; podman rm {c}-new >/dev/null; exit 1; }}
podman rename {c}-new {c}
error=$(podman start {c} 2>&1 >/dev/null) && ready {c} && exit 0
podman rm -f -v {c} >/dev/null 2>&1
podman rename {c}-old {c}; podman start {c} >/dev/null 2>&1
echo "the new koppi did not start, and the old one runs again: $error" >&2; exit 1"#,
        ready = ready(user),
        create = create.join(" "),
    ))
}

/// Changes the places of the koppi and the old one.
pub fn back(name: &str, user: &User) -> Vec<String> {
    let c = container(name);
    to_the_end(format!(
        r#"{ready}
podman container exists {c}-old || {{ echo "there is no old one: {c}-old" >&2; exit 1; }}
change() {{
  podman stop {c} >/dev/null 2>&1
  podman rename {c} {c}-swap && podman rename {c}-old {c} && podman rename {c}-swap {c}-old
  podman start {c} >/dev/null 2>&1
}}
change; ready {c} && exit 0
change
echo "the old koppi did not start, and the new one runs again" >&2; exit 1"#,
        ready = ready(user),
    ))
}

/// Starts `image` with an empty home and no network, checks it, and removes it again.
pub fn check(name: &str, image: &str, user: &User) -> Vec<String> {
    let c = format!("{}-test", container(name));
    let home = "$test_home";
    let mut create = create(name, &c, image, user);
    let mounts = [
        format!("--volume={0}:{0}", user.home),
        format!("--volume=/run/user/{}/podman:/run/koppi-podman", user.uid),
        "--volume=/run:/run/koppi-host:ro".to_owned(),
        "--volume=/dev:/run/koppi-dev".to_owned(),
        "--network=host".to_owned(),
    ];
    create.retain(|word| !mounts.contains(word));
    let image = create.pop().expect("the image is the last word");
    let create: Vec<String> = create.iter().map(|word| quote(word)).collect();
    let words = |line: Vec<String>| line.iter().map(|w| quote(w)).collect::<Vec<_>>().join(" ");
    shell(format!(
        r#"{ready}
mkdir -p "$HOME/.cache/koppi"; test_home=$(mktemp -d "$HOME/.cache/koppi/test-XXXXXX") || exit 1
mkdir -p "{home}/.local/bin"
podman container exists {c} && podman rm -f -v {c} >/dev/null
trap 'podman rm -f -v {c} >/dev/null 2>&1; podman unshare rm -rf "{home}"' EXIT
{create} --network=none --volume="{home}":{user_home} {image} >/dev/null && podman start {c} >/dev/null || exit 1
fail() {{ echo "$1" >&2; exit 1; }}
state=$(podman exec {c} timeout 90 systemctl is-system-running --wait)
[ "$state" = running ] || fail "systemd is $state: $(podman exec {c} systemctl --failed --plain --no-legend)"
ready {c} || fail "systemd of the user or tyttyy does not answer"
podman exec {c} cat /usr/local/lib/koppi/checks > "{home}/checks" || fail "the image has no list of checks"
while read -r line; do
  out=$(podman exec --user={uid} {environment} {c} timeout 60 sh -c "$line" </dev/null 2>&1) \
    || fail "failed: $line: $out"
  echo "$line: $(printf '%s\n' "$out" | head -n 1)"
done < "{home}/checks""#,
        ready = ready(user),
        create = create.join(" "),
        user_home = quote(&user.home),
        uid = user.uid,
        environment = words(environment(user)),
    ))
}

/// What the koppi has beyond its image: packages by hand, and files outside of packages.
pub fn diff(name: &str) -> Vec<String> {
    let c = container(name);
    shell(format!(
        r#"set -e
dir=$(mktemp -d); trap 'rm -rf "$dir"' EXIT
image=$(podman inspect --format '{{{{.Image}}}}' {c})
podman exec {c} apt-mark showmanual | LC_ALL=C sort > "$dir/here"
podman run --rm --network=none --entrypoint= "$image" apt-mark showmanual | LC_ALL=C sort > "$dir/recipe"
LC_ALL=C comm -23 "$dir/here" "$dir/recipe" | sed 's/^/package\t+ /'
LC_ALL=C comm -13 "$dir/here" "$dir/recipe" | sed 's/^/package\t- /'
podman diff {c} | grep -E '^[ACD] /(etc|usr/local|opt)/' > "$dir/changed" || true
# Files of packages come with the package.
cut -c3- "$dir/changed" | podman exec -i {c} sh -c 'xargs -r -d "\n" dpkg -S 2>/dev/null || true' \
  | sed 's/^[^/]*: //' > "$dir/owned"
awk -v owned="$dir/owned" 'BEGIN {{ while ((getline path < owned) > 0) skip[path] = 1 }}
  !(substr($0, 3) in skip) {{ print "file\t" $0 }}' "$dir/changed"
podman exec {c} sh -c '[ -n "$1" ] && cd "$1" && find . -mindepth 1 -maxdepth 1 ! -lname "/usr/local/bin/*"' sh "$(podman inspect \
  --format '{{{{range .Mounts}}}}{{{{if eq .Type "volume"}}}}{{{{.Destination}}}}{{{{end}}}}{{{{end}}}}' {c})" \
  | sed 's:^\./:file\tA ~/.local/bin/:' || true"#
    ))
}

/// The lines of [`diff`] for a person: without what each koppi writes itself, and one line for a
/// directory that is new as a whole.
pub fn readable_diff(text: &str) -> Vec<String> {
    const NOISE: [&str; 13] = [
        "/etc/.pwd.lock",
        "/etc/.updated",
        "/etc/alternatives",
        "/etc/environment",
        "/etc/group-",
        "/etc/hostname",
        "/etc/hosts",
        "/etc/ld.so.cache",
        "/etc/localtime",
        "/etc/machine-id",
        "/etc/mtab",
        "/etc/resolv.conf",
        "/etc/timezone",
    ];
    let below = |path: &str, top: &str| {
        path.strip_prefix(top)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    let files: Vec<(&str, &str)> = text
        .lines()
        .filter_map(|line| line.strip_prefix("file\t")?.split_once(' '))
        .filter(|(_, path)| !NOISE.iter().any(|noise| below(path, noise)))
        // Links that packages make for services of the old kind.
        .filter(|(_, path)| !(path.starts_with("/etc/rc") && path.contains(".d/")))
        .collect();
    let parent_of = |top: &str, path: &str| path != top && below(path, top);
    let packages = text
        .lines()
        .filter_map(|line| line.strip_prefix("package\t"));
    let mut lines: Vec<String> = packages.map(|line| format!("apt  {line}")).collect();
    for (kind, path) in &files {
        let in_new = files
            .iter()
            .any(|(k, top)| *k == "A" && parent_of(top, path));
        // A changed directory has a line only because of what is in it.
        let holder = *kind == "C" && files.iter().any(|(_, other)| parent_of(path, other));
        if !in_new && !holder {
            let sign = match *kind {
                "A" => '+',
                "D" => '-',
                _ => '~',
            };
            lines.push(format!("file {sign} {path}"));
        }
    }
    lines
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
    fn a_koppi_has_the_home_at_the_same_path_and_its_own_session_directory() {
        let create = create("main", "koppi-main", "img", &user());
        assert!(create.contains(&"--volume=/home/user:/home/user".to_owned()));
        assert_eq!(create.last().unwrap(), "img");
        let exec = exec("main", &user(), false, &args(&["tyttyy", "serve"]));
        assert!(
            !exec.contains(&"--tty".to_owned()),
            "a pty would change the protocol bytes"
        );
        assert!(exec.contains(&"--env=TYTTYY_STATE_DIR=/var/lib/koppi/tyttyy".to_owned()));
        assert_eq!(
            exec[exec.len() - 3..],
            args(&["koppi-main", "tyttyy", "serve"])
        );
    }

    #[test]
    fn a_koppi_starts_nothing_but_itself_on_its_host() {
        assert!(
            !create("main", "koppi-main", "img", &user())
                .iter()
                .any(|a| a.contains("restart"))
        );
        let unit = enable_at_boot("main").pop().unwrap();
        assert!(unit.contains("ExecStart=/usr/bin/podman start koppi-main\n"));
        assert!(!unit.contains("podman-restart"));
    }

    #[test]
    fn a_tar_archive_is_what_tar_reads() {
        let tar = tar(&[
            ("Containerfile", false, b"FROM x\n"),
            ("root/a", true, &[b'a'; 512]),
        ]);
        assert_eq!(tar.len(), 512 + 512 + 512 + 512 + 1024);
        assert_eq!(&tar[..13], b"Containerfile");
        assert_eq!(&tar[257..265], b"ustar\x0000");
        assert_eq!(&tar[124..135], b"00000000007");
        let sum: u32 = tar[..512]
            .iter()
            .enumerate()
            .map(|(at, &byte)| u32::from(if (148..156).contains(&at) { b' ' } else { byte }))
            .sum();
        assert_eq!(&tar[148..156], format!("{sum:06o}\0 ").as_bytes());
        assert_eq!(&tar[1024 + 100..1024 + 107], b"0000755");
    }

    #[test]
    fn the_name_of_an_image_says_what_is_in_it() {
        assert_ne!(hash(&[b"ab", b"c"]), hash(&[b"a", b"bc"]));
        assert_eq!(hash(&[b"ab"]), hash(&[b"ab"]));
        assert_eq!(arch("aarch64\n"), Some("arm64"));
        assert_eq!(arch("riscv64"), None);
    }

    #[test]
    fn a_session_works_when_its_agent_says_so_or_a_command_runs() {
        let works = |state: &str, status: &str, foreground: &str| {
            Session::parse(&format!("1\t{state}\t{status}\t{foreground}\tmy title"))
                .unwrap()
                .works()
        };
        assert!(works("running", "working", "claude"));
        assert!(works("running", "", "cargo") && works("running", "", ""));
        for (state, status, foreground) in [
            ("running", "idle", "claude"),
            ("running", "blocked", "claude"),
            ("running", "done", "claude"),
            ("running", "", "zsh"),
            ("running", "", "-bash"),
            ("ended", "working", "claude"),
        ] {
            assert!(
                !works(state, status, foreground),
                "{state} {status} {foreground}"
            );
        }
        assert_eq!(Session::parse("1\trunning"), None);
    }

    #[test]
    fn old_images_go_and_all_others_stay() {
        let script = tidy(&args(&["localhost/koppi/recipe:amd64-1"]))
            .pop()
            .unwrap();
        assert!(script.contains("grep -vxF -e localhost/koppi/recipe:amd64-1 |"));
        assert!(script.contains("prune --force --filter label=koppi.recipe"));
    }

    #[test]
    fn a_check_touches_neither_the_home_nor_the_network() {
        let script = check("main", "img", &user()).pop().unwrap();
        assert!(script.contains("--network=none") && !script.contains("--network=host"));
        assert!(!script.contains("--volume=/home/user:/home/user"));
        assert!(!script.contains("/run/koppi-podman "));
        assert!(script.contains(r#"--volume="$test_home":/home/user img"#));
    }

    #[test]
    fn a_swap_removes_only_the_container_that_is_older_than_the_old_one() {
        let script = swap("main", "img", &user()).pop().unwrap();
        let at = |text: &str| script.find(text).unwrap_or_else(|| panic!("{text}"));
        assert!(at("podman create") < at("podman stop koppi-main "));
        assert!(at("podman rename koppi-main koppi-main-old") < at("podman rename koppi-main-new"));
        assert!(script.contains("--name=koppi-main-new"));
    }

    #[test]
    fn a_diff_names_what_a_person_did() {
        let text = "package\t+ cmatrix\nfile\tC /etc/hosts\nfile\tC /etc/ssh\n\
                    file\tA /etc/ssh/my.conf\nfile\tA /opt/tool\nfile\tA /opt/tool/bin/x\n\
                    file\tC /etc/locale.gen\nfile\tD /etc/motd\nfile\tA /etc/hostsx\n\
                    file\tA /etc/rc2.d/S01x";
        assert_eq!(
            readable_diff(text),
            args(&[
                "apt  + cmatrix",
                "file + /etc/ssh/my.conf",
                "file + /opt/tool",
                "file ~ /etc/locale.gen",
                "file - /etc/motd",
                "file + /etc/hostsx",
            ])
        );
    }
}
