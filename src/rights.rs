//! What the koppi of a project may have: the `koppi.toml` in its directory and in those above it. Pure logic.
//!
//! ```toml
//! internet = true                          # false: only the hosts below
//! hosts = ["example.org:8443"]             # besides the web
//! passwords = ["shop/*"]                   # of pass
//! logins = ["cloudflare/me"]               # of tokenhub
//! files = ["~/.config/shop/key"]           # to read
//! read = ["~/dev/web-kit"]                 # other projects
//! write = ["~/dev/shop-docs"]
//! repos = ["me/shop-docs"]                 # of GitHub, besides its own
//! mail = ["me@example.org"]                # accounts to read. "*" is all
//! browser = ["me@example.org"]             # profiles of web3. "none" is one without logins
//! mcp = ["shop/orders:read"]               # what an MCP server outside gives: its name, and a right of its own
//! commands = ["./build.sh install"]        # run outside, in the directory of the project
//! clipboard = true                         # puts text into the clipboard of the computer
//! vm = true                                # a virtual machine, not only a container
//! systemd = true                           # services in the koppi, and no log of each program
//! ```

use crate::net::opens;

/// The name of a list in the file, and of the same right in a question.
const LISTS: [(&str, &str); 11] = [
    ("hosts", "net"),
    ("passwords", "pass"),
    ("logins", "token"),
    ("files", "file"),
    ("read", "see"),
    ("write", "change"),
    ("repos", "repo"),
    ("mail", "mail"),
    ("browser", "web"),
    ("mcp", "mcp"),
    ("commands", "run"),
];

/// What a new file says: nothing is given, and all names are there to see.
pub const TEMPLATE: &str = "\
# What the agent of this project may use without a question. It cannot change this file.
# The project itself and the internet are always there, and it asks for all else.
#
# passwords = [\"shop/*\"]
# files = [\"~/.config/shop/key\"]
# read = [\"~/dev/other-project\"]
# write = [\"~/dev/other-project\"]
# commands = [\"./install.sh\"]
# internet = false
# clipboard = true
# vm = true
# systemd = true
";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rights {
    pub pass: Vec<String>,
    pub token: Vec<String>,
    pub repo: Vec<String>,
    /// Other projects, below ~/dev.
    pub see: Vec<String>,
    pub change: Vec<String>,
    pub net: Vec<String>,
    /// Accounts of `mailbox`.
    pub mail: Vec<String>,
    /// Profiles of `web3`.
    pub web: Vec<String>,
    /// `server/right`. The server knows what its right means, and `*` at the end is all that begins so.
    pub mcp: Vec<String>,
    /// Files of the computer, as `~/path` or `/path`.
    pub file: Vec<String>,
    /// Commands that run outside, word for word.
    pub run: Vec<String>,
    /// The nearest file that says it counts.
    pub internet: Option<bool>,
    /// Puts text into the clipboard. Its images are there to paste without this.
    pub clipboard: Option<bool>,
    pub vm: Option<bool>,
    /// The first process is systemd. Such a koppi has no log of its programs.
    pub systemd: Option<bool>,
}

impl Rights {
    /// What one file says.
    pub fn of(text: &str) -> Result<Self, String> {
        let mut rights = Self::default();
        for entry in entries(text)? {
            match entry.value {
                Value::Switch(on) => match entry.key {
                    "vm" => rights.vm = Some(on),
                    "systemd" => rights.systemd = Some(on),
                    "clipboard" => rights.clipboard = Some(on),
                    _ => rights.internet = Some(on),
                },
                Value::List(values) => {
                    let list = rights.list(entry.key).ok_or("this is no list")?;
                    list.extend(values.iter().map(|value| inside(entry.key, value)));
                }
            }
        }
        Ok(rights)
    }

    /// These and `more`, which is nearer to the project.
    pub fn and(mut self, more: &Self) -> Self {
        for (key, value) in more.all() {
            if let Some(list) = self.list(key) {
                list.push(value);
            }
        }
        self.internet = more.internet.or(self.internet);
        self.clipboard = more.clipboard.or(self.clipboard);
        self.vm = more.vm.or(self.vm);
        self.systemd = more.systemd.or(self.systemd);
        self
    }

    /// Only what makes the koppi tighter. That counts before the user approved the file.
    pub fn tight(&self) -> Self {
        Self {
            internet: self.internet.filter(|on| !on),
            clipboard: self.clipboard.filter(|on| !on),
            vm: self.vm.filter(|on| *on),
            systemd: self.systemd.filter(|on| !on),
            ..Self::default()
        }
    }

    /// One more, unless `key` is no right.
    pub fn push(&mut self, key: &str, value: &str) -> Result<(), String> {
        check_value(value)?;
        let list = self
            .list(key)
            .ok_or_else(|| format!("{key:?} is no right"))?;
        if !list.iter().any(|each| each == value) {
            list.push(value.to_owned());
        }
        Ok(())
    }

    /// Each right as its key and its value.
    pub fn all(&self) -> Vec<(&'static str, String)> {
        let mut own = self.clone();
        let mut out = Vec::new();
        for (_, key) in LISTS {
            let values = own.list(key).map(std::mem::take).unwrap_or_default();
            out.extend(values.into_iter().map(|value| (key, value)));
        }
        out
    }

    /// For the agent: what counts now, in the words of the file.
    pub fn show(&self) -> String {
        let mut out = String::from(
            "# What this koppi may use without a question, of all files that count and of what the user\n\
             # said yes to. A change of read, write, vm and systemd counts from the next start.\n",
        );
        let all = self.all();
        for (name, key) in LISTS {
            let own = all.iter().filter(|(each, _)| *each == key);
            let mut values: Vec<String> = Vec::new();
            for (_, value) in own {
                let value = if key == "see" || key == "change" {
                    format!("\"~/dev/{value}\"")
                } else {
                    format!("\"{value}\"")
                };
                if !values.contains(&value) {
                    values.push(value);
                }
            }
            if !values.is_empty() {
                out += &format!("{name} = [{}]\n", values.join(", "));
            }
        }
        for (name, is_on) in [
            ("internet", self.internet != Some(false)),
            ("clipboard", self.clipboard == Some(true)),
            ("vm", self.vm == Some(true)),
            ("systemd", self.has_systemd()),
        ] {
            out += &format!("{name} = {is_on}\n");
        }
        out
    }

    /// A virtual machine is the tighter one, so it wins.
    pub fn has_systemd(&self) -> bool {
        self.systemd == Some(true) && self.vm != Some(true)
    }

    fn list(&mut self, key: &str) -> Option<&mut Vec<String>> {
        Some(match key {
            "pass" => &mut self.pass,
            "see" => &mut self.see,
            "change" => &mut self.change,
            "net" => &mut self.net,
            "mail" => &mut self.mail,
            "web" => &mut self.web,
            "mcp" => &mut self.mcp,
            "token" => &mut self.token,
            "repo" => &mut self.repo,
            "file" => &mut self.file,
            "run" => &mut self.run,
            _ => return None,
        })
    }

    /// Whether the koppi reaches `host`. The web is open, unless a file closes it.
    pub fn reaches(&self, host: &str, port: u16) -> bool {
        (self.internet != Some(false) && opens("*", host, port))
            || self.net.iter().any(|rule| opens(rule, host, port))
    }

    /// Whether the koppi gets this without a question.
    pub fn has(&self, name: &str, rest: &str) -> bool {
        let list = match name {
            "pass" => &self.pass,
            "file" => &self.file,
            // Never a part of one: `/*` at the end is a word of the shell here.
            "run" => return self.run.iter().any(|each| each == rest),
            "mail" | "web" => {
                let list = if name == "mail" {
                    &self.mail
                } else {
                    &self.web
                };
                return list.iter().any(|each| each == "*" || each == rest);
            }
            "mcp" => {
                return self.mcp.iter().any(|each| match each.strip_suffix('*') {
                    Some(start) => rest.starts_with(start),
                    None => each == rest,
                });
            }
            // `github` is for each account of it.
            "token" => {
                let provider = rest.split('/').next().unwrap_or_default();
                if self.token.iter().any(|each| each == provider) {
                    return true;
                }
                &self.token
            }
            _ => return false,
        };
        list.iter().any(|each| match each.strip_suffix("/*") {
            Some(directory) => rest
                .strip_prefix(directory)
                .is_some_and(|rest| rest.starts_with('/')),
            None => each == rest,
        })
    }

    /// What the MCP server `name` has to know: its own rights, without its name.
    pub fn grants(&self, name: &str) -> Vec<String> {
        let own = |each: &String| Some(each.strip_prefix(name)?.strip_prefix('/')?.to_owned());
        self.mcp.iter().filter_map(own).collect()
    }

    /// The account for `tokenhub lease github` in a koppi: the one that the rights name, not the one
    /// that tokenhub would choose.
    pub fn account(&self, provider: &str) -> String {
        let is_free = self.token.iter().any(|each| each == provider);
        let named = |each: &&String| {
            each.strip_prefix(provider)
                .is_some_and(|rest| rest.starts_with('/') && rest != "/*")
        };
        match self.token.iter().find(named) {
            Some(account) if !is_free => account.clone(),
            _ => provider.to_owned(),
        }
    }
}

/// A value that a list can have.
fn check_value(value: &str) -> Result<(), String> {
    let wrong = |c: char| c.is_control() || "\"\\#,[]".contains(c);
    if value.trim().is_empty() || value.contains(wrong) {
        return Err(format!("{value:?} cannot be a right"));
    }
    Ok(())
}

/// Projects are `~/dev/name` in the file, and `name` in a question.
fn inside(key: &str, value: &str) -> String {
    let is_project = key == "see" || key == "change";
    let name = value.strip_prefix("~/dev/").filter(|_| is_project);
    name.unwrap_or(value).to_owned()
}

/// `text` with one more right. All other lines stay as the user wrote them.
pub fn add(text: &str, key: &str, value: &str) -> Result<String, String> {
    if key == "clipboard" {
        let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
        let line = "clipboard = true".to_owned();
        match entries(text)?.into_iter().find(|entry| entry.key == key) {
            Some(entry) => lines[entry.first] = line,
            None => lines.push(line),
        }
        return Ok(lines.join("\n") + "\n");
    }
    let (name, key) = LISTS
        .into_iter()
        .find(|(_, own)| *own == key)
        .ok_or_else(|| format!("{key:?} is no right"))?;
    let value = if key == "see" || key == "change" {
        format!("~/dev/{value}")
    } else {
        value.to_owned()
    };
    check(key, &value)?;
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    match entries(text)?.into_iter().find(|entry| entry.key == key) {
        None => lines.push(format!("{name} = [\"{value}\"]")),
        Some(Entry {
            value: Value::List(mut values),
            first,
            last,
            ..
        }) if !values.contains(&value) => {
            if first < last && bare(&lines[first]).ends_with('[') {
                lines.insert(first + 1, format!("    \"{value}\","));
            } else {
                values.push(value);
                let values: Vec<String> = values.iter().map(|each| format!("\"{each}\"")).collect();
                let line = format!("{name} = [{}]", values.join(", "));
                lines.splice(first..=last, [line]);
            }
        }
        Some(_) => {}
    }
    Ok(lines.join("\n") + "\n")
}

/// `text` without one right.
pub fn remove(text: &str, key: &str, value: &str) -> Result<String, String> {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let entry = entries(text)?.into_iter().find(|entry| entry.key == key);
    let entry = entry.ok_or("this right is not there")?;
    let Value::List(values) = entry.value else {
        lines.drain(entry.first..=entry.last);
        return Ok(lines.join("\n") + "\n");
    };
    let left: Vec<String> = values
        .iter()
        .filter(|each| inside(key, each) != value)
        .map(|each| format!("\"{each}\""))
        .collect();
    if left.len() == values.len() {
        return Err("this right is not there".into());
    }
    let (name, _) = LISTS
        .into_iter()
        .find(|(_, own)| *own == key)
        .ok_or("this is no right")?;
    let line = (!left.is_empty()).then(|| format!("{name} = [{}]", left.join(", ")));
    lines.splice(entry.first..=entry.last, line);
    Ok(lines.join("\n") + "\n")
}

/// The name of a right in the file.
pub fn name_of(key: &str) -> &str {
    let own = LISTS.into_iter().find(|(_, own)| *own == key);
    own.map_or(key, |(name, _)| name)
}

enum Value {
    Switch(bool),
    List(Vec<String>),
}

/// `name = value`, on the lines from `first` to `last`.
struct Entry {
    key: &'static str,
    value: Value,
    first: usize,
    last: usize,
}

/// A line without its comment. No value has a `#`.
fn bare(line: &str) -> &str {
    line.split('#').next().unwrap_or_default().trim()
}

/// What is not understood is an error: a mistake must not take or give a right in silence.
fn entries(text: &str) -> Result<Vec<Entry>, String> {
    let mut out: Vec<Entry> = Vec::new();
    let mut lines = text.lines().map(bare).enumerate();
    while let Some((first, line)) = lines.next() {
        if line.is_empty() {
            continue;
        }
        let wrong = |why: String| format!("line {}: {why}", first + 1);
        let (name, value) = line
            .split_once('=')
            .ok_or_else(|| wrong("this is not `name = value`".into()))?;
        let (name, mut value) = (name.trim(), value.trim().to_owned());
        let mut last = first;
        while value.starts_with('[') && !value.ends_with(']') {
            let (index, more) = lines
                .next()
                .ok_or_else(|| wrong("the list has no ]".into()))?;
            last = index;
            value.push_str(more);
        }
        let list = LISTS.into_iter().find(|(own, _)| *own == name);
        let (key, value) = match (list, name) {
            (Some((_, key)), _) => (key, Value::List(values(key, &value).map_err(wrong)?)),
            (None, "internet" | "clipboard" | "vm" | "systemd") => {
                let on = match value.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return Err(wrong(format!("{name} is true or false"))),
                };
                let key = match name {
                    "vm" => "vm",
                    "systemd" => "systemd",
                    "clipboard" => "clipboard",
                    _ => "internet",
                };
                (key, Value::Switch(on))
            }
            _ => {
                let names = LISTS.map(|(name, _)| name).join(", ");
                return Err(wrong(format!(
                    "{name:?} is not one of internet, clipboard, vm, systemd, {names}"
                )));
            }
        };
        if out.iter().any(|entry| entry.key == key) {
            return Err(wrong(format!("{name} is there twice")));
        }
        out.push(Entry {
            key,
            value,
            first,
            last,
        });
    }
    Ok(out)
}

/// `["one", "two"]`
fn values(key: &str, text: &str) -> Result<Vec<String>, String> {
    text.strip_prefix('[')
        .and_then(|text| text.strip_suffix(']'))
        .ok_or("the value is a list: [\"one\", \"two\"]")?
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| {
            let text = value
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
                .ok_or_else(|| format!("{value} is not in quotes"))?;
            check(key, text)?;
            Ok(text.to_owned())
        })
        .collect()
}

/// The name of an MCP server, which is also that of its socket: never a path.
pub fn is_server(name: &str) -> bool {
    let fine = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    !name.is_empty() && name.len() <= 40 && name.chars().all(fine)
}

/// `server/right`. The name of the server is always there in full.
pub fn is_grant(text: &str) -> bool {
    let fine = |c: char| c.is_ascii_alphanumeric() || "/._-@+:".contains(c);
    text.split_once('/').is_some_and(|(server, own)| {
        let start = own.strip_suffix('*').unwrap_or(own);
        is_server(server) && !own.is_empty() && start.chars().all(fine)
    })
}

fn check(key: &str, value: &str) -> Result<(), String> {
    check_value(value)?;
    let is_clean = |path: &str| {
        !path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    };
    let fine = match key {
        "see" | "change" => value.strip_prefix("~/dev/").is_some_and(is_clean),
        "mcp" => is_grant(value),
        "file" => value
            .strip_prefix("~/")
            .or_else(|| value.strip_prefix('/'))
            .is_some_and(is_clean),
        _ => true,
    };
    fine.then_some(()).ok_or_else(|| match key {
        "mcp" => format!("{value:?} is not a right of an MCP server, such as shop/orders:read"),
        "file" => format!("{value:?} is not a full path, such as ~/.config/shop/key"),
        _ => format!("{value:?} is not a project, such as ~/dev/shop"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = r#"
# mine
passwords = ["github/pytty", "apple/*"]  # two
read = [
    # the other one
    "~/dev/perkelelabs/tyttyy",
]
internet = false
"#;

    #[test]
    fn a_file_says_what_a_box_has() {
        let rights = Rights::of(TEXT).unwrap();
        assert_eq!(rights.see, ["perkelelabs/tyttyy"]);
        assert!(rights.has("pass", "github/pytty") && rights.has("pass", "apple/team/key"));
        for other in ["mail", "github", "github/pytty2", "apple", "apples/key"] {
            assert!(!rights.has("pass", other), "{other}");
        }
        assert!(!rights.has("run", "ls") && !rights.has("ssh", ""));
        assert!(!rights.has("do", "ls"));
        assert_eq!(Rights::of(TEMPLATE).unwrap(), Rights::default());
        let all: String = TEMPLATE
            .lines()
            .skip(3)
            .map(|line| format!("{}\n", &line[2..]))
            .collect();
        assert_eq!(
            Rights::of(&all).unwrap().vm,
            Some(true),
            "the examples are right"
        );
    }

    #[test]
    fn systemd_needs_a_yes_and_no_machine() {
        let on = Rights::of("systemd = true").unwrap();
        assert!(on.has_systemd() && !on.tight().has_systemd());
        assert!(
            !on.clone()
                .and(&Rights::of("vm = true").unwrap())
                .has_systemd()
        );
        // One that nobody approved can close it.
        let off = Rights::of("systemd = false").unwrap().tight();
        assert!(!on.and(&off).has_systemd());
    }

    #[test]
    fn the_nearest_file_says_the_last_word() {
        let far = Rights::of("internet = false\npasswords = [\"a\"]").unwrap();
        let near = Rights::of("internet = true\npasswords = [\"b\"]\nvm = true").unwrap();
        let both = far.clone().and(&near);
        assert_eq!((both.internet, both.vm), (Some(true), Some(true)));
        assert_eq!(both.pass, ["a", "b"]);
        // One that nobody approved cannot open what is closed.
        let tight = far.and(&near.tight());
        assert_eq!((tight.internet, tight.vm), (Some(false), Some(true)));
        assert_eq!(tight.pass, ["a"]);
    }

    #[test]
    fn a_right_can_go_again() {
        let text =
            "# a\nrepos = [\"me/a\", \"me/b\"]\nread = [\n  \"~/dev/web\",\n]\nclipboard = true\n";
        let text = remove(text, "repo", "me/a").unwrap();
        assert!(text.contains("repos = [\"me/b\"]\n"));
        let text = remove(&text, "see", "web").unwrap();
        let text = remove(&text, "clipboard", "").unwrap();
        assert_eq!(remove(&text, "repo", "me/b").unwrap(), "# a\n");
        assert!(remove(&text, "repo", "me/c").is_err() && remove(&text, "pass", "a").is_err());
    }

    #[test]
    fn a_question_can_open_the_clipboard_for_good() {
        assert_eq!(
            add("# a\n", "clipboard", "").unwrap(),
            "# a\nclipboard = true\n"
        );
        let text = "clipboard = false\nvm = true\n";
        assert_eq!(
            add(text, "clipboard", "").unwrap(),
            "clipboard = true\nvm = true\n"
        );
    }

    #[test]
    fn the_clipboard_is_closed_unless_it_is_opened() {
        assert_eq!(Rights::default().clipboard, None);
        let open = Rights::of("clipboard = true").unwrap();
        let closed = Rights::of("clipboard = false").unwrap();
        assert_eq!(
            open.clone().and(&Rights::default()).clipboard,
            Some(true),
            "a file above counts"
        );
        assert_eq!(open.clone().and(&closed).clipboard, Some(false));
        // Before the user approved the file, it can only close.
        assert_eq!(open.tight().clipboard, None);
        assert_eq!(open.and(&closed.tight()).clipboard, Some(false));
    }

    #[test]
    fn an_agent_sees_what_counts() {
        let far = Rights::of("clipboard = true\npasswords = [\"a\"]").unwrap();
        let near = Rights::of("passwords = [\"a\", \"b\"]\nread = [\"~/dev/kit\"]").unwrap();
        let both = far.and(&near);
        let text = both.show();
        assert!(text.ends_with(
            "\npasswords = [\"a\", \"b\"]\nread = [\"~/dev/kit\"]\n\
             internet = true\nclipboard = true\nvm = false\nsystemd = false\n"
        ));
        assert_eq!(Rights::of(&text).unwrap().see, both.see);
        let none = Rights::default().show();
        assert!(
            none.ends_with("\ninternet = true\nclipboard = false\nvm = false\nsystemd = false\n")
        );
    }

    #[test]
    fn the_web_is_open_unless_it_is_closed() {
        assert!(Rights::default().reaches("example.org", 443));
        assert!(!Rights::default().reaches("example.org", 22));
        let more = Rights::of("hosts = [\"example.org:22\"]").unwrap();
        assert!(more.reaches("example.org", 22) && more.reaches("other.org", 80));
        let closed = Rights::of("internet = false\nhosts = [\"*.crates.io\"]").unwrap();
        assert!(closed.reaches("static.crates.io", 443));
        assert!(!closed.reaches("example.org", 443));
    }

    #[test]
    fn tokens_are_those_of_the_named_accounts() {
        let rights = Rights::of("logins = [\"github/me\", \"google\"]").unwrap();
        for yes in ["github/me", "google", "google/any"] {
            assert!(rights.has("token", yes), "{yes}");
        }
        for no in ["github", "github/other", "claude", "googles", "googles/a"] {
            assert!(!rights.has("token", no), "{no}");
        }
        assert_eq!(rights.account("github"), "github/me");
        assert_eq!(rights.account("google"), "google");
        assert_eq!(rights.account("claude"), "claude");
    }

    #[test]
    fn a_server_gets_its_own_rights_only() {
        let rights = Rights::of("mcp = [\"shop/a:read\", \"shop/b:*\", \"shop-2/c\"]").unwrap();
        assert_eq!(rights.grants("shop"), ["a:read", "b:*"]);
        assert_eq!(rights.grants("shop-2"), ["c"]);
        assert!(rights.grants("sho").is_empty() && rights.tight().mcp.is_empty());
        assert!(rights.has("mcp", "shop/a:read") && rights.has("mcp", "shop/b:pay"));
        for no in ["shop/a:pay", "shop/a", "shop/bc:read", "shop-2/cd"] {
            assert!(!rights.has("mcp", no), "{no}");
        }
        for wrong in [
            "*", "shop", "shop/", "sh*/a", "../a/b", "Shop/a", "shop/a b", "shop/*/a",
        ] {
            assert!(add("", "mcp", wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_mistake_is_an_error() {
        for wrong in [
            "password = [\"a\"]",
            "passwords = \"a\"",
            "passwords = [a]",
            "passwords = [\"a\"",
            "passwords",
            "[shop]",
            "vm = yes",
            "vm = true\nvm = false",
            "read = [\"~/.ssh\"]",
            "read = [\"~/dev/../.ssh\"]",
            "read = [\"shop\"]",
            "files = [\"key\"]",
            "files = [\"~/a/../b\"]",
        ] {
            assert!(Rights::of(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_new_right_changes_one_line() {
        let more = add(TEXT, "pass", "new").unwrap();
        let line = r#"passwords = ["github/pytty", "apple/*", "new"]"#;
        assert_eq!(
            more,
            TEXT.replace(r#"passwords = ["github/pytty", "apple/*"]  # two"#, line)
        );
        assert_eq!(add(&more, "pass", "new").unwrap(), more);
        let more = add(TEXT, "see", "shop").unwrap();
        assert_eq!(
            more,
            TEXT.replace("read = [\n", "read = [\n    \"~/dev/shop\",\n")
        );
        assert_eq!(
            Rights::of(&more).unwrap().see,
            ["shop", "perkelelabs/tyttyy"]
        );
        assert_eq!(
            add(TEMPLATE, "file", "~/key").unwrap(),
            format!("{TEMPLATE}files = [\"~/key\"]\n")
        );
        for wrong in ["a\"]\nhosts = [\"*", "a, b", "", "#"] {
            assert!(add("", "pass", wrong).is_err(), "{wrong}");
        }
        assert!(add("", "do", "ls").is_err());
    }

    #[test]
    fn a_command_counts_word_for_word() {
        let text = add("", "run", "./build.sh install").unwrap();
        assert_eq!(text, "commands = [\"./build.sh install\"]\n");
        let rights = Rights::of(&text).unwrap();
        assert!(rights.has("run", "./build.sh install"));
        for other in [
            "./build.sh",
            "./build.sh install; id",
            "./build.sh  install",
            "",
        ] {
            assert!(!rights.has("run", other), "{other}");
        }
        let star = Rights::of("commands = [\"ls /*\"]").unwrap();
        assert!(star.has("run", "ls /*") && !star.has("run", "ls /etc"));
        assert!(rights.tight().run.is_empty(), "it waits for a yes");
        // A list in the file has no way to write these.
        for wrong in ["echo \"a\"", "a, b", "a # b", "[ -e a ]", "a\\b"] {
            assert!(add("", "run", wrong).is_err(), "{wrong}");
        }
    }
}
