//! `mailbox` and `web3` for a koppi. They run outside, where their logins are, and only the commands that are named
//! here. Files go through a directory of their own, so no path of the koppi is used outside.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

type Result<T> = std::result::Result<T, String>;

/// All files of one command, in one direction.
const MOST: u64 = 256 << 20;

/// What the user has to allow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Needs {
    Nothing,
    /// This right: its key and value.
    Right(&'static str, String),
    /// A yes each time, to this text.
    Yes(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub needs: Needs,
    /// With `--flag=value` as two words.
    pub args: Vec<String>,
    /// The places in `args` with files that the command reads.
    pub reads: Vec<usize>,
    /// The one with the file or directory that it makes.
    pub writes: Option<usize>,
}

/// What a command of a koppi needs. Pure. `profile` is `WEB3_PROFILE` of the koppi.
pub fn plan(program: &str, args: &[String], profile: &str) -> Result<Plan> {
    match program {
        "mailbox" => mailbox(args),
        "web3" => web3(args, profile),
        "agentleman" => agentleman(args),
        _ => Err(format!("a koppi has no {program}")),
    }
}

struct Words {
    /// The flags with a value: name, place of the value.
    flags: Vec<(String, usize)>,
    /// The places of the others.
    plain: Vec<usize>,
    args: Vec<String>,
}

/// Reads `args` when only these flags are possible.
fn words(args: &[String], first: usize, valued: &[&str], alone: &[&str]) -> Result<Words> {
    let mut out = Words {
        flags: Vec::new(),
        plain: Vec::new(),
        args: args[..first].to_vec(),
    };
    let mut rest = args[first..].iter();
    while let Some(word) = rest.next() {
        let (name, value) = match word.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value.to_owned())),
            _ => (word.as_str(), None),
        };
        if !name.starts_with('-') || name == "-" {
            out.plain.push(out.args.len());
            out.args.push(word.clone());
        } else if valued.contains(&name) {
            let value = value.or_else(|| rest.next().cloned());
            let value = value.ok_or_else(|| format!("{name} has no value"))?;
            out.flags.push((name.to_owned(), out.args.len() + 1));
            out.args.extend([name.to_owned(), value]);
        } else if alone.contains(&name) && value.is_none() {
            out.args.push(word.clone());
        } else {
            return Err(format!("{name} is not possible in a koppi"));
        }
    }
    Ok(out)
}

impl Words {
    fn all(&self, name: &str) -> Vec<&str> {
        let own = self.flags.iter().filter(|(flag, _)| flag == name);
        own.map(|(_, at)| self.args[*at].as_str()).collect()
    }

    fn places(&self, names: &[&str]) -> Vec<usize> {
        let own = self.flags.iter();
        let own = own.filter(|(flag, _)| names.contains(&flag.as_str()));
        own.map(|(_, at)| *at).collect()
    }

    fn has(&self, name: &str) -> bool {
        self.args.iter().any(|word| word == name)
    }
}

fn mailbox(args: &[String]) -> Result<Plan> {
    let first = args.first().map_or("", String::as_str);
    let second = args.get(1).map_or("", String::as_str);
    let writes_calendar = first == "calendar" && ["add", "update", "delete"].contains(&second);
    let (skip, valued, alone): (_, &[&str], &[&str]) = match first {
        "accounts" => (1, &[], &[]),
        "search" | "fetch-code" => (
            1,
            &[
                "--from",
                "--to",
                "--subject",
                "--after",
                "--before",
                "--raw",
                "--account",
                "--provider",
                "--max",
                "--since",
                "--max-age-sec",
                "--timeout",
                "--poll",
                "--pattern",
            ],
            &["--unread", "--has-attachment"],
        ),
        "drafts" => (1, &["--account", "--provider", "--max"], &[]),
        "read" => (1, &["--account", "--provider"], &[]),
        "attachment" => (
            1,
            &["--account", "--provider", "--name", "--index"],
            &["--any"],
        ),
        "calendar" if writes_calendar => (
            2,
            &[
                "--account",
                "--provider",
                "--title",
                "--start",
                "--end",
                "--location",
                "--description-file",
                "--attendee",
            ],
            &["--notify", "--dry-run"],
        ),
        "calendar" => (
            1,
            &["--from", "--to", "--account", "--provider"],
            &["--all"],
        ),
        "send" => (
            1,
            &[
                "--account",
                "--provider",
                "--to",
                "--cc",
                "--subject",
                "--body-file",
                "--attach",
                "--reply-to-message",
            ],
            &["--dry-run"],
        ),
        _ => {
            return Err("a koppi has: mailbox accounts, search, read, attachment, fetch-code, drafts, calendar, send".into());
        }
    };
    let words = words(args, skip, valued, alone)?;
    let accounts = words.all("--account");
    let account = match accounts[..] {
        [] if first == "accounts" || words.has("--all") => "*",
        [] => "default",
        [one] => one,
        _ => return Err("one account at a time".into()),
    };
    let writes = match first {
        "read" | "attachment" => {
            let place = words.plain.get(1).ok_or("where to?")?;
            Some(*place)
        }
        _ => None,
    };
    let is_read = !writes_calendar && first != "send" || words.has("--dry-run");
    let needs = if is_read {
        Needs::Right("mail", account.to_owned())
    } else {
        // All that decides who gets it. A text that is cut could hide one of them.
        let mut text = format!(
            "{first} {}as {account}",
            if writes_calendar {
                format!("{second} ")
            } else {
                String::new()
            }
        );
        for (flag, name) in [
            ("--to", "to"),
            ("--cc", "cc"),
            ("--attendee", "for"),
            ("--subject", "about"),
            ("--title", "about"),
            ("--start", "at"),
            ("--reply-to-message", "answer to"),
        ] {
            for value in words.all(flag) {
                text += &format!(", {name} {value}");
            }
        }
        for place in &words.plain {
            text += &format!(", {}", words.args[*place]);
        }
        for place in words.places(&["--attach"]) {
            text += &format!(", with {}", name_of(&words.args[place])?);
        }
        if text.len() > 290 || text.chars().any(char::is_control) {
            return Err("the addresses and the subject are too long to ask the user".into());
        }
        Needs::Yes(text)
    };
    let reads = words.places(&["--body-file", "--attach", "--description-file"]);
    Ok(Plan {
        needs,
        args: words.args,
        reads,
        writes,
    })
}

/// What the hooks of the agents say: a turn began or ended, or the title is another one.
fn agentleman(args: &[String]) -> Result<Plan> {
    let word = |at: usize| args.get(at).map_or("", String::as_str);
    let (first, valued): (_, &[&str]) = match (word(0), word(1)) {
        ("hook", "start" | "stop" | "needs-input") => (2, &["--source"]),
        ("sync-title", _) => (1, &["--source", "--title", "--parent-pid", "--stamp-file"]),
        ("sync-restore", _) => (1, &["--source", "--id", "--parent-pid", "--stamp-file"]),
        _ => return Err("a koppi has only the hooks of agentleman".into()),
    };
    let words = words(args, first, valued, &[])?;
    let source = words.all("--source");
    if !words.plain.is_empty() || !matches!(source[..], ["claude" | "codex" | "agy"]) {
        return Err("this is no hook".into());
    }
    let mut out = args[..first].to_vec();
    // The processes and files of the koppi are not those of outside.
    for (flag, at) in &words.flags {
        if !["--parent-pid", "--stamp-file"].contains(&flag.as_str()) {
            out.push(format!("{flag}={}", words.args[*at]));
        }
    }
    Ok(Plan {
        needs: Needs::Nothing,
        args: out,
        reads: Vec::new(),
        writes: None,
    })
}

/// The JSON of a hook for outside: its paths become those that `path` gives, or go away.
pub fn payload(input: &str, path: impl Fn(&str) -> Option<String>) -> String {
    let mut value: Value = serde_json::from_str(input).unwrap_or_default();
    for key in ["transcript_path", "transcriptPath", "agent_transcript_path"] {
        if let Some(old) = value.get(key) {
            let new = old.as_str().and_then(&path);
            value[key] = new.unwrap_or_default().into();
        }
    }
    value.to_string()
}

fn web3(args: &[String], profile: &str) -> Result<Plan> {
    const FIRST: [&str; 13] = [
        "go", "reload", "exec", "wait", "crawl", "pdf", "network", "page", "viewport", "tab",
        "extract", "do", "status",
    ];
    let word = |at: usize| args.get(at).map_or("", String::as_str);
    let closed = matches!((word(0), word(1)), ("do", "upload") | ("page", "tail"));
    if closed || !(FIRST.contains(&word(0)) || word(0) == "reset") {
        return Err(format!(
            "web3 {} {} is not possible in a koppi",
            word(0),
            word(1)
        ));
    }
    // The browser is not on this computer, but it has files too.
    let is_place = |word: &String| {
        let word = word.trim().to_ascii_lowercase();
        ["file:", "chrome:", "devtools:", "view-source:"]
            .iter()
            .any(|start| word.starts_with(start))
    };
    if word(0) != "exec" && args.iter().any(is_place) {
        return Err("only the web is possible".into());
    }
    let mut out = Vec::new();
    let mut writes = None;
    let mut rest = args.iter();
    while let Some(word) = rest.next() {
        if word == "--output" {
            let to = rest.next().ok_or("--output has no value")?;
            writes = Some(out.len() + 1);
            out.extend([word.clone(), to.clone()]);
        } else if let Some(to) = word.strip_prefix("--output=") {
            writes = Some(out.len() + 1);
            out.extend(["--output".to_owned(), to.to_owned()]);
        } else if word.starts_with("--file") {
            return Err(format!("{word} is not possible in a koppi"));
        } else {
            out.push(word.clone());
        }
    }
    let fine = |c: char| c.is_ascii_alphanumeric() || "._@+-".contains(c);
    if !profile.chars().all(fine) {
        return Err("this is no profile".into());
    }
    let profile = if profile.is_empty() { "none" } else { profile };
    Ok(Plan {
        needs: Needs::Right("web", profile.to_owned()),
        args: out,
        reads: Vec::new(),
        writes,
    })
}

/// The last part of a path. Empty for `.` and the like: then the place is the directory itself.
fn name_of(path: &str) -> Result<String> {
    let name = Path::new(path)
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    if name.chars().any(char::is_control) || name.starts_with('-') {
        return Err(format!("{name:?} is no name for a file"));
    }
    Ok(name.into_owned())
}

// --- files on the way ---

fn failed(err: std::io::Error) -> String {
    err.to_string()
}

/// One line of JSON with the names and sizes of `files`, and then all of them.
fn send(to: &mut impl Write, mut what: Value, files: &[(String, Vec<u8>)]) -> Result<()> {
    let names: Vec<Value> = files
        .iter()
        .map(|(name, data)| json!([name, data.len()]))
        .collect();
    what["files"] = names.into();
    to.write_all(format!("{what}\n").as_bytes())
        .map_err(failed)?;
    for (_, data) in files {
        to.write_all(data).map_err(failed)?;
    }
    to.flush().map_err(failed)
}

type Files = Vec<(String, Vec<u8>)>;

fn receive(from: &mut impl BufRead) -> Result<(Value, Files)> {
    let mut line = String::new();
    from.by_ref()
        .take(1 << 20)
        .read_line(&mut line)
        .map_err(failed)?;
    let what: Value = serde_json::from_str(&line).map_err(|_| "the other side is gone")?;
    let mut files = Vec::new();
    let mut left = MOST;
    for each in what["files"].as_array().into_iter().flatten() {
        let (Some(name), Some(size)) = (each[0].as_str(), each[1].as_u64()) else {
            return Err("a file has no name".into());
        };
        left = left.checked_sub(size).ok_or("the files are too large")?;
        let mut data = Vec::new();
        from.by_ref()
            .take(size)
            .read_to_end(&mut data)
            .map_err(failed)?;
        if data.len() as u64 != size {
            return Err("a file is cut off".into());
        }
        files.push((name.to_owned(), data));
    }
    Ok((what, files))
}

/// Outside: takes the command of a koppi from `stream`.
pub struct Request {
    pub program: String,
    pub plan: Plan,
    pub profile: String,
    /// What a hook got.
    pub input: String,
    files: Files,
}

pub fn request(stream: &mut impl BufRead) -> Result<Request> {
    let (what, files) = receive(stream)?;
    let text = |key: &str| what[key].as_str().unwrap_or_default().to_owned();
    let args = what["args"].as_array().into_iter().flatten();
    let args: Option<Vec<String>> = args.map(|arg| arg.as_str().map(str::to_owned)).collect();
    let args = args.ok_or("a word is no text")?;
    if args.iter().any(|arg| arg.contains('\0')) {
        return Err("a word is no text".into());
    }
    let (program, profile, input) = (text("program"), text("profile"), text("input"));
    let plan = plan(&program, &args, &profile)?;
    if plan.reads.len() != files.len() {
        return Err("the files are not those of the command".into());
    }
    Ok(Request {
        program,
        plan,
        profile,
        input,
        files,
    })
}

impl Request {
    /// The words for the command, whose directory is `dir`. Its files are there now.
    pub fn place(&self, dir: &Path) -> Result<Vec<String>> {
        let mut args = self.plan.args.clone();
        for (index, (at, (_, data))) in self.plan.reads.iter().zip(&self.files).enumerate() {
            let own = dir.join("in").join(index.to_string());
            fs::create_dir_all(&own).map_err(failed)?;
            let file = own.join(name_of(&args[*at])?);
            fs::write(&file, data).map_err(failed)?;
            args[*at] = file.to_string_lossy().into_owned();
        }
        let out = dir.join("out");
        fs::create_dir_all(&out).map_err(failed)?;
        if let Some(at) = self.plan.writes {
            args[at] = out.join(name_of(&args[at])?).to_string_lossy().into_owned();
        }
        Ok(args)
    }
}

/// Outside: what the command said and made.
pub fn respond(stream: &mut impl Write, done: &std::process::Output, dir: &Path) -> Result<()> {
    let out = dir.join("out");
    let mut files = Vec::new();
    collect(&out, &out, &mut files, &mut MOST.clone())?;
    let place = format!("{}/", out.display());
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace(&place, "");
    let what = json!({
        "code": done.status.code().unwrap_or(1),
        "out": text(&done.stdout),
        "err": text(&done.stderr),
    });
    send(stream, what, &files)
}

fn collect(top: &Path, dir: &Path, files: &mut Files, left: &mut u64) -> Result<()> {
    for entry in fs::read_dir(dir).map_err(failed)?.flatten() {
        let (path, about) = (entry.path(), entry.metadata().map_err(failed)?);
        if about.is_dir() {
            collect(top, &path, files, left)?;
        } else if about.is_file() {
            *left = left
                .checked_sub(about.len())
                .ok_or("the files are too large")?;
            let name = path.strip_prefix(top).map_err(|err| err.to_string())?;
            files.push((
                name.to_string_lossy().into_owned(),
                fs::read(&path).map_err(failed)?,
            ));
        }
    }
    Ok(())
}

/// Inside: the files that the command reads, and the words for the other side.
pub fn ask(stream: &mut (impl Read + Write), program: &str, args: &[String]) -> Result<i32> {
    let profile = std::env::var("WEB3_PROFILE").unwrap_or_default();
    let plan = plan(program, args, &profile)?;
    let mut input = String::new();
    if program == "agentleman" && args.first().is_some_and(|word| word == "hook") {
        let _ = std::io::stdin().take(512 << 10).read_to_string(&mut input);
    }
    let mut files = Vec::new();
    for at in &plan.reads {
        let data = fs::read(&plan.args[*at]).map_err(|err| format!("{}: {err}", plan.args[*at]))?;
        files.push((String::new(), data));
    }
    send(
        stream,
        json!({ "program": program, "args": plan.args, "profile": profile, "input": input }),
        &files,
    )?;
    let mut stream = BufReader::new(stream);
    crate::isolate::wait(&mut stream)?;
    let (what, files) = receive(&mut stream)?;
    // What the command calls `x` is `dir/x` here.
    let to = plan
        .writes
        .map(|at| PathBuf::from(&plan.args[at]))
        .unwrap_or_default();
    let dir = if to.file_name().is_some() {
        to.parent().map(Path::to_owned).unwrap_or_default()
    } else {
        to
    };
    for (name, data) in files {
        let path = dir.join(name);
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
        }
        fs::write(&path, data).map_err(|err| format!("{}: {err}", path.display()))?;
    }
    print!("{}", what["out"].as_str().unwrap_or_default());
    eprint!("{}", what["err"].as_str().unwrap_or_default());
    Ok(what["code"]
        .as_i64()
        .and_then(|code| i32::try_from(code).ok())
        .unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(program: &str, text: &str) -> Result<Plan> {
        let args: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
        plan(program, &args, "me@example.org")
    }

    fn right(text: &str) -> String {
        match of("mailbox", text).unwrap().needs {
            Needs::Right("mail", account) => account,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn reading_mail_needs_the_account() {
        assert_eq!(right("search invoice --account a@b.c --max 5"), "a@b.c");
        assert_eq!(right("search invoice"), "default");
        assert_eq!(
            right("calendar --from 2026-01-01 --to 2026-01-02 --all"),
            "*"
        );
        assert_eq!(right("accounts"), "*");
        assert_eq!(
            right("send --account=a@b.c --to x@y.z --subject s --body-file b --dry-run"),
            "a@b.c"
        );
        for wrong in [
            "token",
            "auth a@b.c",
            "setup-personal a",
            "web3-consent x",
            "check",
            "",
            "read 1",
            "draft-delete 1",
            "search --creds x",
            "accounts --help",
            "search a --account a --account b",
        ] {
            assert!(of("mailbox", wrong).is_err(), "{wrong}");
        }
        let plan = of("mailbox", "read --account a@b.c 12 out/dir").unwrap();
        assert_eq!(plan.args[plan.writes.unwrap()], "out/dir");
    }

    #[test]
    fn mail_that_goes_out_is_a_question_with_all_who_get_it() {
        let plan = of(
            "mailbox",
            "send --account a@b.c --to x@y.z --to=q@y.z --cc w@y.z --subject hi --body-file b.txt --attach d/e.pdf",
        );
        let plan = plan.unwrap();
        assert_eq!(
            plan.needs,
            Needs::Yes("send as a@b.c, to x@y.z, to q@y.z, cc w@y.z, about hi, with e.pdf".into())
        );
        let reads: Vec<_> = plan
            .reads
            .iter()
            .map(|at| plan.args[*at].as_str())
            .collect();
        assert_eq!(reads, ["b.txt", "d/e.pdf"]);
        let long = format!(
            "send --account a@b.c --to {}@y.z --body-file b",
            "x".repeat(300)
        );
        assert!(of("mailbox", &long).is_err());
        let delete = of("mailbox", "calendar delete 77 --account a@b.c").unwrap();
        assert_eq!(
            delete.needs,
            Needs::Yes("calendar delete as a@b.c, 77".into())
        );
    }

    #[test]
    fn the_browser_of_a_box_only_has_the_web() {
        let plan = of("web3", "page screenshot --output=shots/a.png").unwrap();
        assert_eq!(plan.needs, Needs::Right("web", "me@example.org".into()));
        assert_eq!(plan.args[plan.writes.unwrap()], "shots/a.png");
        assert!(of("web3", "go https://example.org").is_ok());
        for wrong in [
            "go file:///etc/passwd",
            "tab create FILE:///x",
            "do upload a b",
            "cookies list",
            "attach",
            "admin",
            "install",
            "open vnc",
            "record save",
            "page tail",
            "",
            "extract reader file:///x",
        ] {
            assert!(of("web3", wrong).is_err(), "{wrong}");
        }
        assert!(super::plan("web3", &["status".into()], "../x").is_err());
        assert!(super::plan("sh", &[], "").is_err());
    }

    #[test]
    fn a_hook_names_no_process_and_no_file() {
        let plan = of(
            "agentleman",
            "sync-title --source claude --title x --parent-pid 1 --stamp-file /etc/x",
        )
        .unwrap();
        assert_eq!(plan.args, ["sync-title", "--source=claude", "--title=x"]);
        assert!(of("agentleman", "hook stop --source codex").is_ok());
        for wrong in [
            "launch -- sh",
            "hook stop",
            "hook stop --source sh",
            "hook run --source agy",
            "daemon",
            "",
        ] {
            assert!(of("agentleman", wrong).is_err(), "{wrong}");
        }
        let text = payload(r#"{"transcript_path":"/etc/x","cwd":"/a"}"#, |_| None);
        assert_eq!(text, r#"{"cwd":"/a","transcript_path":""}"#);
    }

    #[test]
    fn files_come_through_and_no_path_does() {
        let dir = std::env::temp_dir().join(format!("koppi-tools-{}", std::process::id()));
        let args = [
            "send",
            "--account",
            "a",
            "--to",
            "b",
            "--body-file",
            "../../etc/x",
        ];
        let what = json!({ "program": "mailbox", "args": args, "profile": "" });
        let mut wire = Vec::new();
        send(&mut wire, what, &[(String::new(), b"hello".to_vec())]).unwrap();
        let request = request(&mut &wire[..]).unwrap();
        let args = request.place(&dir).unwrap();
        assert_eq!(args[6], dir.join("in/0/x").to_string_lossy());
        assert_eq!(fs::read(&args[6]).unwrap(), b"hello");
        fs::create_dir_all(dir.join("out/a")).unwrap();
        fs::write(dir.join("out/a/b"), "made").unwrap();
        std::os::unix::fs::symlink("/etc/passwd", dir.join("out/link")).unwrap();
        let mut files = Vec::new();
        collect(&dir.join("out"), &dir.join("out"), &mut files, &mut 100).unwrap();
        assert_eq!(files, [("a/b".to_owned(), b"made".to_vec())]);
        fs::remove_dir_all(&dir).unwrap();
        // Without its file, or cut off.
        assert!(super::request(&mut &wire[..wire.len() - 1]).is_err());
    }
}
