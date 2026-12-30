//! The images of the clipboard for a koppi. An agent takes a pasted image from `wl-paste` itself, and a koppi has no
//! Wayland. Only images: the terminal pastes text without help, and copied text can be a password.

use std::io::{Read, Write};
use std::process::{Command, Stdio};

type Result<T> = std::result::Result<T, String>;

const MOST: u64 = 64 << 20;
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
    fn a_box_does_not_see_the_other_types() {
        let all = "text/plain\nimage/png\nx-special/gnome-copied-files\nimage/x-other\n";
        assert_eq!(images(all), "image/png\n");
    }
}
