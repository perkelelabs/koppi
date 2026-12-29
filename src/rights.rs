//! What the box of each directory may have: `~/.config/koppi/rights`. Pure logic.
//!
//! ```toml
//! [perkelelabs]                      # and all below it
//! see = ["agents"]
//!
//! [perkelelabs/pytty]
//! pass = ["github/pytty", "apple/*"]
//! see = ["perkelelabs/tyttyy"]       # to read
//! change = ["perkelelabs/site"]      # to write too
//! repo = ["perkelelabs/site"]       # of GitHub, besides its own
//! token = ["cloudflare/me"]         # of tokenhub
//! mail = ["me@example.org"]          # to read with mailbox. "*" is all accounts
//! web = ["me@example.org"]           # a profile of web3. "none" is a browser without logins
//! file = ["/home/me/.config/shop/key"]  # to read, with `koppi ask file`
//! net = ["example.org:8443"]        # besides the web, which is open. "none" closes the web
//! runtime = ["vm"]                  # a virtual machine, not only a container
//! ```

use crate::net::opens;

const KEYS: [&str; 11] = [
    "pass", "repo", "token", "see", "change", "net", "mail", "web", "file", "give", "runtime",
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rights {
    pub pass: Vec<String>,
    pub token: Vec<String>,
    pub repo: Vec<String>,
    pub see: Vec<String>,
    pub change: Vec<String>,
    pub give: Vec<String>,
    pub net: Vec<String>,
    /// Accounts of `mailbox`.
    pub mail: Vec<String>,
    /// Profiles of `web3`.
    pub web: Vec<String>,
    /// Files of the computer, by their full path.
    pub file: Vec<String>,
    /// The last one counts: `podman` or `vm`.
    pub runtime: Vec<String>,
}

impl Rights {
    /// The rights of `directory`, a path below ~/dev: those of its section and of the ones above.
    pub fn of(text: &str, directory: &str) -> Result<Self, String> {
        let mut rights = Self::default();
        let mut applies = false;
        for (index, line) in text.lines().enumerate() {
            let wrong = |why: &str| format!("rights, line {}: {why}", index + 1);
            match parse(line).map_err(|why| wrong(&why))? {
                Line::Nothing => {}
                Line::Section(name) => applies = is_in(directory, name),
                Line::Right(key, values) => {
                    for value in &values {
                        if key == "see" || key == "change" {
                            check_directory(value).map_err(|why| wrong(&why))?;
                        }
                        if key == "runtime" && !["podman", "vm"].contains(&value.as_str()) {
                            return Err(wrong("the runtime is podman or vm"));
                        }
                    }
                    if applies {
                        rights.list(key).extend(values);
                    }
                }
            }
        }
        Ok(rights)
    }

    /// These and `more`.
    pub fn and(mut self, more: &Self) -> Self {
        let mut more = more.clone();
        for key in KEYS {
            let new = std::mem::take(more.list(key));
            self.list(key).extend(new);
        }
        self
    }

    /// One more, unless `key` is no right.
    pub fn push(&mut self, key: &str, value: &str) -> Result<(), String> {
        if !KEYS.contains(&key) {
            return Err(format!("{key:?} is not one of {}", KEYS.join(", ")));
        }
        check_value(value)?;
        let list = self.list(key);
        if !list.iter().any(|each| each == value) {
            list.push(value.to_owned());
        }
        Ok(())
    }

    /// Each right as its key and its value.
    pub fn all(&self) -> Vec<(&'static str, String)> {
        let mut own = self.clone();
        let mut out = Vec::new();
        // The runtime is no right.
        for key in KEYS.into_iter().filter(|key| *key != "runtime") {
            let values = std::mem::take(own.list(key));
            out.extend(values.into_iter().map(|value| (key, value)));
        }
        out
    }

    fn list(&mut self, key: &str) -> &mut Vec<String> {
        match key {
            "pass" => &mut self.pass,
            "see" => &mut self.see,
            "change" => &mut self.change,
            "net" => &mut self.net,
            "mail" => &mut self.mail,
            "web" => &mut self.web,
            "token" => &mut self.token,
            "repo" => &mut self.repo,
            "file" => &mut self.file,
            "runtime" => &mut self.runtime,
            _ => &mut self.give,
        }
    }

    /// Whether the box reaches `host`. The web is open, unless `net` has `none`: then only what it names.
    pub fn reaches(&self, host: &str, port: u16) -> bool {
        let is_closed = self.net.iter().any(|rule| rule == "none");
        (!is_closed && opens("*", host, port))
            || self.net.iter().any(|rule| opens(rule, host, port))
    }

    /// Whether the box gets this without a question.
    pub fn has(&self, name: &str, rest: &str) -> bool {
        let list = match name {
            "pass" => &self.pass,
            "file" => &self.file,
            "mail" | "web" => {
                let list = if name == "mail" {
                    &self.mail
                } else {
                    &self.web
                };
                return list.iter().any(|each| each == "*" || each == rest);
            }
            // `github` is for each account of it.
            "token" => {
                let provider = rest.split('/').next().unwrap_or_default();
                if self.token.iter().any(|each| each == provider) {
                    return true;
                }
                &self.token
            }
            _ => return self.give.iter().any(|each| each == name),
        };
        list.iter().any(|each| match each.strip_suffix("/*") {
            Some(directory) => rest
                .strip_prefix(directory)
                .is_some_and(|rest| rest.starts_with('/')),
            None => each == rest,
        })
    }

    /// The account for `tokenhub lease github` in a box: the one that the rights name, not the one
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

/// A value that a line of the file can have.
fn check_value(value: &str) -> Result<(), String> {
    let wrong = |c: char| c.is_control() || "\"\\#,[]".contains(c);
    if value.trim().is_empty() || value.contains(wrong) {
        return Err(format!("{value:?} cannot be a right"));
    }
    Ok(())
}

/// `text` with one more right for `directory`. All other lines stay as the user wrote them.
pub fn add(text: &str, directory: &str, key: &str, value: &str) -> Result<String, String> {
    check_value(value)?;
    if key == "see" || key == "change" {
        check_directory(value)?;
    }
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let mut at = None;
    for (index, line) in text.lines().enumerate() {
        match parse(line)? {
            Line::Section(name) if at.is_some() && name != directory => break,
            Line::Section(name) if name == directory => at = Some(index),
            Line::Right(each, mut values) if at.is_some() && each == key => {
                if !values.iter().any(|each| each == value) {
                    values.push(value.to_owned());
                    lines[index] = right(key, &values);
                }
                return Ok(lines.join("\n") + "\n");
            }
            _ => {}
        }
    }
    let line = right(key, &[value.to_owned()]);
    match at {
        Some(index) => lines.insert(index + 1, line),
        None => {
            if lines.last().is_some_and(|line| !line.is_empty()) {
                lines.push(String::new());
            }
            lines.extend([format!("[{directory}]"), line]);
        }
    }
    Ok(lines.join("\n") + "\n")
}

fn right(key: &str, values: &[String]) -> String {
    let values: Vec<String> = values.iter().map(|value| format!("\"{value}\"")).collect();
    format!("{key} = [{}]", values.join(", "))
}

enum Line<'a> {
    Nothing,
    Section(&'a str),
    Right(&'a str, Vec<String>),
}

/// A line that is not understood is an error: a mistake must not take or give a right in silence.
fn parse(line: &str) -> Result<Line<'_>, String> {
    // No value has a `#`.
    let line = line.split('#').next().unwrap_or_default().trim();
    if line.is_empty() {
        return Ok(Line::Nothing);
    }
    if let Some(name) = line
        .strip_prefix('[')
        .and_then(|line| line.strip_suffix(']'))
    {
        let name = name.trim_matches('"');
        check_directory(name)?;
        return Ok(Line::Section(name));
    }
    let (key, values) = line.split_once('=').ok_or("this has no =")?;
    let key = key.trim();
    if !KEYS.contains(&key) {
        return Err(format!("{key:?} is not one of {}", KEYS.join(", ")));
    }
    let values = values
        .trim()
        .strip_prefix('[')
        .and_then(|v| v.strip_suffix(']'));
    let values = values.ok_or("the value is a list on one line: [\"one\", \"two\"]")?;
    let values = values
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let values = values.map(|value| {
        let text = value.strip_prefix('"').and_then(|v| v.strip_suffix('"'));
        let text = text.filter(|text| !text.is_empty() && !text.contains(['"', '\\']));
        text.map(str::to_owned)
            .ok_or_else(|| format!("{value} is not in quotes"))
    });
    Ok(Line::Right(key, values.collect::<Result<_, _>>()?))
}

/// A path below ~/dev.
fn check_directory(name: &str) -> Result<(), String> {
    let fine = !name
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..");
    fine.then_some(())
        .ok_or_else(|| format!("{name:?} is not a directory below ~/dev"))
}

fn is_in(directory: &str, section: &str) -> bool {
    directory
        .strip_prefix(section)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = r#"
[perkelelabs]          # all of them
see = ["agents"]

[perkelelabs/pytty]
pass = ["github/pytty", "apple/*"]
see = ["perkelelabs/tyttyy"]
give = ["github"]

[mail]
pass = ["mail"]
"#;

    #[test]
    fn a_directory_has_its_rights_and_those_above() {
        let rights = Rights::of(TEXT, "perkelelabs/pytty").unwrap();
        assert_eq!(rights.see, ["agents", "perkelelabs/tyttyy"]);
        assert!(rights.has("pass", "github/pytty") && rights.has("pass", "apple/team/key"));
        assert!(rights.has("github", ""));
        for other in ["mail", "github", "github/pytty2", "apple", "apples/key"] {
            assert!(!rights.has("pass", other), "{other}");
        }
        assert_eq!(
            Rights::of(TEXT, "perkelelabs/tyttyy").unwrap().see,
            ["agents"]
        );
        for none in ["perkelelabs2", "other", "perkele"] {
            assert_eq!(Rights::of(TEXT, none).unwrap(), Rights::default(), "{none}");
        }
    }

    #[test]
    fn tokens_are_those_of_the_named_accounts() {
        let text = "[a]\ntoken = [\"github/me\", \"google\"]\n";
        let rights = Rights::of(text, "a").unwrap();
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
    fn the_web_is_open_unless_it_is_closed() {
        let of = |net: &str| Rights::of(&format!("[a]\nnet = [{net}]"), "a").unwrap();
        assert!(Rights::default().reaches("example.org", 443));
        assert!(!Rights::default().reaches("example.org", 22));
        let more = of("\"example.org:22\"");
        assert!(more.reaches("example.org", 22) && more.reaches("other.org", 80));
        let closed = of("\"none\", \"*.crates.io\"");
        assert!(closed.reaches("static.crates.io", 443));
        assert!(!closed.reaches("example.org", 443) && !closed.reaches("none.org", 443));
    }

    #[test]
    fn a_file_is_named_by_its_path() {
        let rights = Rights::of("[a]\nfile = [\"/home/me/key\"]", "a").unwrap();
        assert!(rights.has("file", "/home/me/key"));
        assert!(!rights.has("file", "/home/me/key2") && !rights.has("pass", "/home/me/key"));
    }

    #[test]
    fn a_mistake_is_an_error() {
        for wrong in [
            "pas = [\"a\"]",
            "pass = \"a\"",
            "pass = [a]",
            "pass",
            "[a/../b]",
            "[/a]",
            "see = [\"../.ssh\"]",
            "see = [\"/etc\"]",
        ] {
            assert!(Rights::of(wrong, "a").is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_new_right_changes_one_line() {
        let more = add(TEXT, "perkelelabs/pytty", "pass", "new").unwrap();
        let line = r#"pass = ["github/pytty", "apple/*", "new"]"#;
        assert_eq!(
            more,
            TEXT.replace(r#"pass = ["github/pytty", "apple/*"]"#, line)
        );
        assert_eq!(
            add(&more, "perkelelabs/pytty", "pass", "new").unwrap(),
            more
        );
        let other = add(TEXT, "perkelelabs", "give", "github").unwrap();
        assert!(
            Rights::of(&other, "perkelelabs/x")
                .unwrap()
                .has("github", "")
        );
        assert!(!Rights::of(&other, "mail").unwrap().has("github", ""));
        for wrong in ["a\"]\nnet = [\"*", "a, b", "", "#"] {
            assert!(add("", "one", "pass", wrong).is_err(), "{wrong}");
        }
        let mut more = Rights::default();
        more.push("net", "a").unwrap();
        assert!(more.push("nets", "a").is_err());
        let both = Rights::of("[x]\nnet = [\"b\"]", "x").unwrap().and(&more);
        assert_eq!(
            both.all(),
            [("net", "b".to_owned()), ("net", "a".to_owned())]
        );
        let first = add("", "one", "pass", "a").unwrap();
        assert_eq!(first, "[one]\npass = [\"a\"]\n");
        assert_eq!(
            add(&first, "two", "pass", "b").unwrap(),
            format!("{first}\n[two]\npass = [\"b\"]\n")
        );
    }

    #[test]
    fn the_last_runtime_counts_and_is_no_right() {
        let text = "[a]\nruntime = [\"vm\"]\n[a/b]\nruntime = [\"podman\"]\n";
        let of = |directory: &str| Rights::of(text, directory).unwrap();
        assert_eq!(of("a").runtime.last().unwrap(), "vm");
        assert_eq!(of("a/b").runtime.last().unwrap(), "podman");
        assert!(of("a").all().is_empty());
        assert!(Rights::of("[a]\nruntime = [\"docker\"]", "b").is_err());
    }
}
