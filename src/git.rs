//! Git of a koppi with GitHub. The login never goes into the koppi: a token of GitHub is for all
//! repositories of the user. The koppi asks for a repository here, and only those that it may use get
//! the login outside.

use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::http::{Head, copy_plain};

/// The port in the koppi.
pub const PORT: u16 = 3129;

// --- pure logic ---

/// What git asks for: `owner/name` in small letters, and whether it is to change it.
#[derive(Debug, PartialEq, Eq)]
pub struct Wish {
    pub repository: String,
    pub is_push: bool,
    /// The path and the query for GitHub.
    pub path: String,
}

/// Only the four requests of git. All else of GitHub is not for the login.
pub fn wish(method: &str, target: &str) -> Option<Wish> {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let (owner, rest) = path.strip_prefix('/')?.split_once('/')?;
    let (name, rest) = rest.split_once('/')?;
    let service = match (method, rest) {
        ("GET", "info/refs") => query.strip_prefix("service=")?,
        ("POST", "git-upload-pack" | "git-receive-pack") if query.is_empty() => rest,
        _ => return None,
    };
    let is_push = match service {
        "git-upload-pack" => false,
        "git-receive-pack" => true,
        _ => return None,
    };
    let repository = repository(&format!("{owner}/{name}"))?;
    let end = if query.is_empty() {
        String::new()
    } else {
        format!("?{query}")
    };
    Some(Wish {
        path: format!("/{repository}.git/{rest}{end}"),
        repository,
        is_push,
    })
}

/// `owner/name`, as GitHub writes them, in small letters.
pub fn repository(text: &str) -> Option<String> {
    let text = text.strip_suffix(".git").unwrap_or(text);
    let (owner, name) = text.split_once('/')?;
    let fine = |part: &str| {
        let letter = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
        !part.is_empty() && !part.starts_with(['.', '-']) && part.chars().all(letter)
    };
    (fine(owner) && fine(name)).then(|| text.to_ascii_lowercase())
}

/// The repository of an address, if it is at GitHub.
pub fn of_address(address: &str) -> Option<String> {
    let starts = [
        "https://github.com/",
        "git@github.com:",
        "ssh://git@github.com/",
    ];
    let mut rest = starts
        .iter()
        .filter_map(|start| address.trim().strip_prefix(start));
    repository(rest.next()?.trim_end_matches('/'))
}

// --- the connection ---

/// The repository that the project belongs to. A koppi cannot change `.git/config`.
pub fn origin(project: &Path) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(project)
        .args(["config", "--get", "remote.origin.url"])
        .output()
        .ok()?;
    of_address(&String::from_utf8(out.stdout).ok()?)
}

pub fn refuse(stream: &mut UnixStream, why: &str) {
    let body = format!("koppi: {why}\n");
    let size = body.len();
    let head = "HTTP/1.1 403 Closed in this koppi\r\nConnection: close\r\nContent-Type: text/plain";
    let _ = stream.write_all(format!("{head}\r\nContent-Length: {size}\r\n\r\n{body}").as_bytes());
}

/// Sends one request to GitHub with curl, and the answer back. `login`: with the token of the user.
/// Gives how many bytes went out.
pub fn pass_on(
    stream: &mut UnixStream,
    head: &Head,
    wish: &Wish,
    login: bool,
    own: &Path,
) -> Result<u64, String> {
    // Not on the command line, where others can read it.
    let mut settings = String::new();
    if login {
        let out = Command::new("tokenhub")
            .args(["lease", "github", "--print-token"])
            .stdin(Stdio::null())
            .output()
            .map_err(|err| format!("tokenhub: {err}"))?;
        let token = String::from_utf8(out.stdout).unwrap_or_default();
        let token = token.trim();
        let fine = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.';
        if !out.status.success() || token.is_empty() || !token.chars().all(fine) {
            return Err("tokenhub gives no login for GitHub".into());
        }
        settings.push_str(&format!("user = \"x-access-token:{token}\"\n"));
    }
    for name in ["Content-Type", "Accept", "Content-Encoding", "Git-Protocol"] {
        if let Some(value) = head.get(name) {
            let value = value.replace(['"', '\\'], "");
            settings.push_str(&format!("header = \"{name}: {value}\"\n"));
        }
    }
    let file = own.join(format!("curl-{:?}", std::thread::current().id()));
    let _ = fs::remove_file(&file);
    let mut options = fs::OpenOptions::new();
    options
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&file)
        .and_then(|mut file| file.write_all(settings.as_bytes()))
        .map_err(|err| err.to_string())?;
    let done = curl(stream, head, wish, &file);
    let _ = fs::remove_file(&file);
    done
}

fn curl(stream: &mut UnixStream, head: &Head, wish: &Wish, file: &Path) -> Result<u64, String> {
    let is_post = head.words().0 == "POST";
    let mut command = Command::new("curl");
    // Without ~/.curlrc, redirects or a proxy.
    command
        .args([
            "-q",
            "-sS",
            "-N",
            "-i",
            "--http1.1",
            "--noproxy",
            "*",
            "--proto",
            "=https",
        ])
        .args(["-H", "User-Agent: git/2", "-H", "Expect:"])
        .arg("--config")
        .arg(file);
    if is_post {
        command.args(["-X", "POST", "-T", "-"]);
    }
    let mut child = command
        .arg(format!("https://github.com{}", wish.path))
        .stdin(if is_post {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("curl: {err}"))?;
    let body = head.request_body()?;
    let mut from = stream.try_clone().map_err(|err| err.to_string())?;
    let input = child.stdin.take();
    let sender = std::thread::spawn(move || match input {
        Some(mut input) => copy_plain(&mut from, &mut input, body),
        None => Ok(0),
    });
    let mut out = child.stdout.take().ok_or("curl has no output")?;
    let answer = (|| {
        let mut answer = Head::read(&mut out)?.ok_or("GitHub did not answer")?;
        while answer.words().1.starts_with('1') {
            answer = Head::read(&mut out)?.ok_or("GitHub did not answer")?;
        }
        // curl gives the body without chunks.
        for name in [
            "Transfer-Encoding",
            "Content-Length",
            "Connection",
            "Set-Cookie",
        ] {
            answer.remove(name);
        }
        answer.headers.push(("Connection".into(), "close".into()));
        stream
            .write_all(&answer.bytes())
            .map_err(|err| err.to_string())?;
        std::io::copy(&mut out, stream).map_err(|err| err.to_string())
    })();
    if answer.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
    let _ = stream.shutdown(std::net::Shutdown::Both);
    let sent = sender.join().map_err(|_| "the request broke")?;
    answer?;
    sent
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_git_gets_through() {
        let fetch = wish("GET", "/Me/One.git/info/refs?service=git-upload-pack").unwrap();
        assert_eq!(
            (fetch.repository.as_str(), fetch.is_push),
            ("me/one", false)
        );
        assert_eq!(fetch.path, "/me/one.git/info/refs?service=git-upload-pack");
        let push = wish("POST", "/me/one/git-receive-pack").unwrap();
        assert!(push.is_push && push.path == "/me/one.git/git-receive-pack");
        assert!(
            wish("GET", "/me/one/info/refs?service=git-receive-pack")
                .unwrap()
                .is_push
        );
        for (method, wrong) in [
            ("GET", "/me/one/settings"),
            ("GET", "/me/one/info/refs"),
            ("GET", "/me/one/info/refs?service=git-upload-pack&x=y"),
            ("POST", "/me/one/git-receive-pack?x"),
            ("DELETE", "/me/one/git-receive-pack"),
            ("GET", "/me/../info/refs?service=git-upload-pack"),
            ("GET", "/me/one/../two/info/refs?service=git-upload-pack"),
            ("GET", "/me/o%2e/info/refs?service=git-upload-pack"),
            (
                "GET",
                "https://github.com/me/one/info/refs?service=git-upload-pack",
            ),
        ] {
            assert_eq!(wish(method, wrong), None, "{wrong}");
        }
    }

    #[test]
    fn an_address_names_a_repository() {
        for address in [
            "https://github.com/me/One.git",
            "git@github.com:me/one.git\n",
            "ssh://git@github.com/me/one/",
        ] {
            assert_eq!(of_address(address).as_deref(), Some("me/one"), "{address}");
        }
        for other in [
            "https://github.com.evil.org/me/one",
            "https://gitlab.com/me/one",
            "/srv/x",
            "",
        ] {
            assert_eq!(of_address(other), None, "{other}");
        }
    }
}
