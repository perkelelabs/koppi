//! As much of HTTP/1.1 as the connections of a koppi need. What it does not understand is an error,
//! because a connection that nobody can read would not be in the log.

use std::io::{Read, Write};

const LONGEST_HEAD: usize = 64 << 10;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Head {
    /// The request or the status line.
    pub first: String,
    pub headers: Vec<(String, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Body {
    None,
    Length(u64),
    Chunked,
    UntilClose,
}

impl Head {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(bytes).ok()?;
        let mut lines = text.strip_suffix("\r\n\r\n")?.split("\r\n");
        let first = lines.next()?.to_owned();
        let headers = lines.map(|line| {
            let (name, value) = line.split_once(':')?;
            let fine = !name.is_empty() && !name.contains(char::is_whitespace);
            let clean = !value.contains(['\r', '\n', '\0']);
            (fine && clean).then(|| (name.to_owned(), value.trim().to_owned()))
        });
        Some(Self {
            first,
            headers: headers.collect::<Option<_>>()?,
        })
    }

    /// The next head of a connection, or nothing at its end.
    pub fn read(from: &mut impl Read) -> Result<Option<Self>, String> {
        let mut bytes = Vec::new();
        let mut byte = [0];
        while !bytes.ends_with(b"\r\n\r\n") {
            if bytes.len() > LONGEST_HEAD {
                return Err("the head is too long".into());
            }
            match from.read(&mut byte) {
                Ok(1) => bytes.push(byte[0]),
                _ if bytes.is_empty() => return Ok(None),
                _ => return Err("the head has no end".into()),
            }
        }
        Self::parse(&bytes)
            .map(Some)
            .ok_or("this is no HTTP".into())
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        let mut all = self.headers.iter();
        all.find(|(each, _)| each.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn remove(&mut self, name: &str) {
        self.headers
            .retain(|(each, _)| !each.eq_ignore_ascii_case(name));
    }

    pub fn words(&self) -> (&str, &str) {
        let mut words = self.first.split(' ');
        (
            words.next().unwrap_or_default(),
            words.next().unwrap_or_default(),
        )
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut out = format!("{}\r\n", self.first);
        for (name, value) in &self.headers {
            out.push_str(&format!("{name}: {value}\r\n"));
        }
        (out + "\r\n").into_bytes()
    }

    /// Two lengths, or a length and chunks, could be read in two ways.
    fn length(&self) -> Result<Option<Body>, String> {
        let count = |name: &str| {
            let all = self.headers.iter();
            all.filter(|(each, _)| each.eq_ignore_ascii_case(name))
                .count()
        };
        let unclear = || "the length is not clear".to_owned();
        match (count("content-length"), count("transfer-encoding")) {
            (0, 0) => Ok(None),
            (1, 0) => {
                let text = self.get("content-length").unwrap_or_default();
                let fine = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
                let length = fine.then(|| text.parse().ok()).flatten();
                length
                    .map(|length| Some(Body::Length(length)))
                    .ok_or_else(unclear)
            }
            (0, 1) => {
                let text = self.get("transfer-encoding").unwrap_or_default();
                let fine = text.eq_ignore_ascii_case("chunked");
                fine.then_some(Some(Body::Chunked)).ok_or_else(unclear)
            }
            _ => Err(unclear()),
        }
    }

    pub fn request_body(&self) -> Result<Body, String> {
        Ok(self.length()?.unwrap_or(Body::None))
    }

    /// `method` is that of the request.
    pub fn response_body(&self, method: &str) -> Result<Body, String> {
        let status = self.words().1;
        if method == "HEAD" || status.starts_with('1') || status == "204" || status == "304" {
            return Ok(Body::None);
        }
        Ok(self.length()?.unwrap_or(Body::UntilClose))
    }
}

/// Copies one body as it is. `see` gets it without the lengths of the chunks.
pub fn copy(
    from: &mut impl Read,
    to: &mut impl Write,
    body: Body,
    see: &mut impl FnMut(&[u8]),
) -> Result<(), String> {
    match body {
        Body::None => Ok(()),
        Body::Length(length) => part(from, to, Some(length), see),
        Body::UntilClose => part(from, to, None, see),
        Body::Chunked => loop {
            let line = line(from)?;
            to.write_all(&line).map_err(|err| err.to_string())?;
            let text = String::from_utf8_lossy(&line);
            let size = text.split(';').next().unwrap_or_default().trim();
            let size = u64::from_str_radix(size, 16).map_err(|_| "this is no chunk")?;
            if size == 0 {
                // Headers can follow. An empty line is the end.
                loop {
                    let line = self::line(from)?;
                    to.write_all(&line).map_err(|err| err.to_string())?;
                    if line == b"\r\n" {
                        return to.flush().map_err(|err| err.to_string());
                    }
                }
            }
            part(from, to, Some(size), see)?;
            part(from, to, Some(2), &mut |_| {})?;
        },
    }
}

/// The body itself, without the lengths of the chunks.
pub fn copy_plain(from: &mut impl Read, to: &mut impl Write, body: Body) -> Result<u64, String> {
    let mut size = 0;
    let mut failed = Ok(());
    copy(from, &mut std::io::sink(), body, &mut |bytes| {
        size += bytes.len() as u64;
        if failed.is_ok() {
            failed = to.write_all(bytes);
        }
    })?;
    failed.map_err(|err| err.to_string()).map(|()| size)
}

fn line(from: &mut impl Read) -> Result<Vec<u8>, String> {
    let mut line = Vec::new();
    let mut byte = [0];
    while !line.ends_with(b"\r\n") {
        if line.len() > 8192 || !matches!(from.read(&mut byte), Ok(1)) {
            return Err("a chunk has no end".into());
        }
        line.push(byte[0]);
    }
    Ok(line)
}

fn part(
    from: &mut impl Read,
    to: &mut impl Write,
    length: Option<u64>,
    see: &mut impl FnMut(&[u8]),
) -> Result<(), String> {
    let mut left = length.unwrap_or(u64::MAX);
    let mut buffer = [0; 32 << 10];
    while left > 0 {
        let most = buffer
            .len()
            .min(usize::try_from(left).unwrap_or(usize::MAX));
        let size = from
            .read(&mut buffer[..most])
            .map_err(|err| err.to_string())?;
        if size == 0 {
            return if length.is_none() {
                Ok(())
            } else {
                Err("the body has no end".into())
            };
        }
        see(&buffer[..size]);
        to.write_all(&buffer[..size])
            .map_err(|err| err.to_string())?;
        left -= size as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chunked_body_is_copied_and_seen() {
        let text = b"5\r\nhello\r\n4;x=y\r\n you\r\n0\r\nA: b\r\n\r\nNEXT";
        let (mut from, mut to, mut seen) = (&text[..], Vec::new(), Vec::new());
        copy(&mut from, &mut to, Body::Chunked, &mut |b| {
            seen.extend_from_slice(b)
        })
        .unwrap();
        assert_eq!((&to[..], from), (&text[..text.len() - 4], &b"NEXT"[..]));
        assert_eq!(seen, b"hello you");
        let mut plain = Vec::new();
        assert_eq!(copy_plain(&mut &text[..], &mut plain, Body::Chunked), Ok(9));
        assert_eq!(plain, b"hello you");
    }

    #[test]
    fn an_unclear_length_is_an_error() {
        let head =
            |text: &str| Head::parse(format!("POST / HTTP/1.1\r\n{text}\r\n\r\n").as_bytes());
        for wrong in [
            "Content-Length: 1\r\nContent-Length: 2",
            "Content-Length: 1\r\nTransfer-Encoding: chunked",
            "Content-Length: +1",
            "Transfer-Encoding: gzip, chunked",
        ] {
            assert!(head(wrong).unwrap().request_body().is_err(), "{wrong}");
        }
        assert!(head("Content-Length : 1").is_none() && head(" x: 1").is_none());
        assert_eq!(
            head("content-length: 7").unwrap().request_body(),
            Ok(Body::Length(7))
        );
        let ok = Head::parse(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\n").unwrap();
        assert_eq!(ok.response_body("HEAD"), Ok(Body::None));
        assert_eq!(ok.response_body("GET"), Ok(Body::Length(7)));
    }
}
