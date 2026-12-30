//! The images of the clipboard for a koppi. An agent takes a pasted image from `wl-paste` itself, and a koppi has no
//! Wayland. Only images: the terminal pastes text without help, and copied text can be a password.
//!
//! The other way, `wl-copy`, is only for text, and only with `clipboard = true` in `koppi.toml`.

use std::io::{Read, Write};
use std::process::{Command, Stdio};

type Result<T> = std::result::Result<T, String>;

const MOST: u64 = 64 << 20;
/// Of a text that a koppi copies.
const MOST_TEXT: usize = 1 << 20;
const TYPES: [&str; 6] = [
    "image/png",
    "image/jpeg",
    "image/jpg",
    "image/gif",
    "image/webp",
    "image/bmp",
];

/// What to ask for: `list` or a type.
pub fn wanted(args: &[&str]) -> Result<String> {
    let mut found = None;
    let mut rest = args.iter();
    while let Some(word) = rest.next() {
        match *word {
            "-l" | "--list-types" => return Ok("list".into()),
            "-n" | "--no-newline" => {}
            "-t" | "--type" => found = rest.next().copied(),
            word => match word.strip_prefix("--type=") {
                Some(kind) => found = Some(kind),
                None => return Err(format!("{word} is not possible in a koppi")),
            },
        }
    }
    found
        .filter(|kind| TYPES.contains(kind))
        .map(str::to_owned)
        .ok_or_else(|| "a koppi gets only images: paste text with the terminal".into())
}

/// The types of `text` that a koppi may know of.
fn images(text: &str) -> String {
    let own = text.lines().filter(|line| TYPES.contains(line));
    own.map(|line| format!("{line}\n")).collect()
}

/// Outside: the list of types, or the image.
pub fn read(what: &str) -> Result<Vec<u8>> {
    let args = match what {
        "list" => vec!["--list-types"],
        kind if TYPES.contains(&kind) => vec!["--no-newline", "--type", kind],
        _ => return Err("a koppi gets only images of the clipboard".into()),
    };
    // The program that has the image can hang.
    let mut child = Command::new("timeout")
        .args(["10", "wl-paste"])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("wl-paste: {err}"))?;
    let mut data = Vec::new();
    let got = child
        .stdout
        .take()
        .ok_or("wl-paste says nothing")?
        .take(MOST + 1)
        .read_to_end(&mut data);
    // The pipe is closed now, so it ends also when the image is too large.
    let done = child.wait().map_err(|err| err.to_string())?;
    got.map_err(|err| err.to_string())?;
    if data.len() as u64 > MOST {
        return Err("the image is too large".into());
    }
    if !done.success() {
        return Err("there is no such image in the clipboard".into());
    }
    if what == "list" {
        data = images(&String::from_utf8_lossy(&data)).into_bytes();
        if data.is_empty() {
            return Err("there is no image in the clipboard".into());
        }
    }
    Ok(data)
}

/// Inside a koppi: `wl-paste`.
pub fn paste(args: &[&str]) -> Result<()> {
    let line = format!("clipboard {}", wanted(args)?);
    let mut stream = crate::net::outside(&line).ok_or("this is not in a koppi")?;
    crate::isolate::wait(&mut stream)?;
    let mut out = std::io::stdout().lock();
    std::io::copy(&mut stream, &mut out).map_err(|err| err.to_string())?;
    out.flush().map_err(|err| err.to_string())
}

/// What a koppi wants to copy.
#[derive(Debug, PartialEq, Eq)]
struct Copy {
    /// The words of the command, or else what comes in.
    text: Option<String>,
    /// Without the newline at the end.
    trims: bool,
}

/// The arguments of `wl-copy` that are possible in a koppi.
fn wish(args: &[&str]) -> Result<Copy> {
    let mut trims = false;
    let mut kind = None;
    let mut rest = args.iter();
    let mut words: Vec<&str> = Vec::new();
    while let Some(word) = rest.next() {
        match *word {
            "-n" | "--trim-newline" => trims = true,
            "-t" | "--type" => kind = Some(*rest.next().ok_or("--type needs a type")?),
            "--" => {
                words.extend(rest);
                break;
            }
            word => match word.strip_prefix("--type=") {
                Some(own) => kind = Some(own),
                None if word.len() > 1 && word.starts_with('-') => {
                    return Err(format!("{word} is not possible in a koppi"));
                }
                None => {
                    words.push(word);
                    words.extend(rest);
                    break;
                }
            },
        }
    }
    if kind.is_some_and(|kind| !kind.starts_with("text/plain")) {
        return Err("a koppi copies only plain text".into());
    }
    let text = (!words.is_empty()).then(|| words.join(" "));
    Ok(Copy { text, trims })
}

/// The size of a text that a koppi says it has.
pub fn size(text: &str) -> Result<usize> {
    let size = text.parse().map_err(|_| "this is no size")?;
    match size {
        0 => Err("there is no text to copy".into()),
        1..=MOST_TEXT => Ok(size),
        _ => Err("the text is too long".into()),
    }
}

/// The user pastes this outside, maybe into a shell. An escape could end the paste there and type the rest.
fn plain(data: &[u8]) -> Result<&str> {
    let text = std::str::from_utf8(data).map_err(|_| "a koppi copies only text")?;
    if text
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err("the text has control characters".into());
    }
    Ok(text)
}

/// Outside: puts the text into the clipboard.
pub fn write(data: &[u8]) -> Result<()> {
    let text = plain(data)?;
    // It stays in the background to give the text, so it gets no pipe of this one to hold.
    let mut child = Command::new("timeout")
        .args(["10", "wl-copy", "--type", "text/plain"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("wl-copy: {err}"))?;
    let sent = child
        .stdin
        .take()
        .ok_or("wl-copy takes nothing")?
        .write_all(text.as_bytes());
    let done = child.wait().map_err(|err| err.to_string())?;
    if !done.success() {
        return Err("wl-copy does not work on this computer".into());
    }
    sent.map_err(|err| err.to_string())
}

/// Inside a koppi: `wl-copy`.
pub fn copy(args: &[&str]) -> Result<()> {
    let failed = |err: std::io::Error| err.to_string();
    let wish = wish(args)?;
    let mut data = match wish.text {
        Some(text) => text.into_bytes(),
        None => {
            let mut data = Vec::new();
            std::io::stdin()
                .take(MOST_TEXT as u64 + 2)
                .read_to_end(&mut data)
                .map_err(failed)?;
            data
        }
    };
    if wish.trims && data.ends_with(b"\n") {
        data.pop();
    }
    let line = format!("copy {}", size(&data.len().to_string())?);
    plain(&data)?;
    let mut stream = crate::net::outside(&line).ok_or("this is not in a koppi")?;
    crate::isolate::wait(&mut stream)?;
    stream.write_all(&data).map_err(failed)?;
    crate::isolate::wait(&mut stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_images_are_possible() {
        assert_eq!(wanted(&["-l"]).unwrap(), "list");
        assert_eq!(wanted(&["--type", "image/png"]).unwrap(), "image/png");
        assert_eq!(wanted(&["-n", "--type=image/bmp"]).unwrap(), "image/bmp");
        for wrong in [
            &[][..],
            &["-t"],
            &["-t", "text/plain"],
            &["-t", "image"],
            &["--watch", "sh"],
            &["--primary", "-t", "image/png"],
        ] {
            assert!(wanted(wrong).is_err(), "{wrong:?}");
        }
        for wrong in ["", "text/plain", "image", "--watch"] {
            assert!(read(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_box_copies_only_plain_text() {
        let text = |args: &[&str]| wish(args).unwrap().text;
        assert_eq!(text(&[]), None);
        assert_eq!(text(&["two", "words", "-n"]).unwrap(), "two words -n");
        assert_eq!(text(&["-t", "text/plain", "--", "-x"]).unwrap(), "-x");
        assert!(wish(&["-n"]).unwrap().trims);
        for wrong in [
            &["-t"][..],
            &["-t", "image/png"],
            &["--type=text/html", "a"],
            &["--primary", "a"],
            &["--clear"],
        ] {
            assert!(wish(wrong).is_err(), "{wrong:?}");
        }
        assert_eq!(plain("yö\n\tja".as_bytes()).unwrap(), "yö\n\tja");
        for wrong in [
            &b"a\x1b[201~b"[..],
            b"a\rb",
            b"a\0",
            "\u{9b}".as_bytes(),
            b"\xff",
        ] {
            assert!(plain(wrong).is_err(), "{wrong:?}");
        }
        assert_eq!(size("1048576").unwrap(), MOST_TEXT);
        for wrong in ["", "0", "-1", "1048577", "a"] {
            assert!(size(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_box_does_not_see_the_other_types() {
        let all = "text/plain\nimage/png\nx-special/gnome-copied-files\nimage/x-other\n";
        assert_eq!(images(all), "image/png\n");
    }
}
