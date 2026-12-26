//! What a box did: one JSON line for each event, written outside, where the box cannot change it.
//! A box that goes over a limit of `~/dev/agents/koppi/stops` is killed.

use std::collections::{HashMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

// --- pure logic ---

/// The limits. The events with one are in `count`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stops {
    /// Addresses and repositories that were closed, in a minute.
    pub refused: u64,
    /// Secrets that it got, in a minute.
    pub secrets: u64,
    /// Bytes to the internet, in all.
    pub sent: u64,
    /// `*` is any text. For what the model tells a tool to do, and for programs that start.
    pub calls: Vec<String>,
}

impl Default for Stops {
    fn default() -> Self {
        Self {
            refused: 100,
            secrets: 30,
            sent: 1 << 30,
            calls: Vec::new(),
        }
    }
}

impl Stops {
    /// ```toml
    /// refused = 100
    /// secrets = 30
    /// sent = 1000M
    /// call = *rm -rf /p*
    /// ```
    pub fn of(text: &str) -> Result<Self, String> {
        let mut stops = Self::default();
        for (index, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let wrong = |why: &str| format!("stops, line {}: {why}", index + 1);
            let (key, value) = line.split_once('=').ok_or_else(|| wrong("this has no ="))?;
            let value = value.trim();
            let size = || size(value).ok_or_else(|| wrong("this is no number"));
            match key.trim() {
                "refused" => stops.refused = size()?,
                "secrets" => stops.secrets = size()?,
                "sent" => stops.sent = size()?,
                "call" if !value.is_empty() => stops.calls.push(value.to_owned()),
                _ => return Err(wrong("the names are refused, secrets, sent and call")),
            }
        }
        Ok(stops)
    }
}

fn size(text: &str) -> Option<u64> {
    let (number, unit) = match text.strip_suffix(['k', 'M', 'G']) {
        Some(number) => (number, &text[number.len()..]),
        None => (text, ""),
    };
    let unit = match unit {
        "k" => 1 << 10,
        "M" => 1 << 20,
        "G" => 1 << 30,
        _ => 1,
    };
    number.trim().parse::<u64>().ok()?.checked_mul(unit)
}

/// `*` is any text, also none.
fn is_like(pattern: &str, text: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = text.strip_prefix(first) else {
        return false;
    };
    let mut parts: Vec<&str> = parts.collect();
    let Some(last) = parts.pop() else {
        return rest.is_empty();
    };
    for part in parts {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

/// Each text in a JSON value, so that the limits do not see its escapes.
fn texts<'a>(value: &'a Value, out: &mut Vec<&'a str>) {
    match value {
        Value::String(text) => out.push(text),
        Value::Array(all) => all.iter().for_each(|each| texts(each, out)),
        Value::Object(all) => all.values().for_each(|each| texts(each, out)),
        _ => {}
    }
}

/// Counts events, and says why the box has to stop.
#[derive(Debug, Default)]
struct Counts {
    refused: VecDeque<Instant>,
    secrets: VecDeque<Instant>,
    sent: u64,
}

fn in_a_minute(times: &mut VecDeque<Instant>, now: Instant) -> u64 {
    times.push_back(now);
    while times
        .front()
        .is_some_and(|first| now.duration_since(*first) > Duration::from_secs(60))
    {
        times.pop_front();
    }
    times.len() as u64
}

impl Counts {
    fn why(&mut self, stops: &Stops, now: Instant, kind: &str, what: &Value) -> Option<String> {
        match kind {
            "refused" => (in_a_minute(&mut self.refused, now) > stops.refused)
                .then(|| format!("more than {} refused in a minute", stops.refused)),
            "secret" => (in_a_minute(&mut self.secrets, now) > stops.secrets)
                .then(|| format!("more than {} secrets in a minute", stops.secrets)),
            "call" | "exec" => {
                let mut all = Vec::new();
                texts(what, &mut all);
                let mut calls = stops.calls.iter();
                // The words of a program are in a list, and as one text in a call of the model.
                let line = what["args"].as_array().map(|args| {
                    let words = args.iter().filter_map(Value::as_str);
                    words.collect::<Vec<_>>().join(" ")
                });
                all.extend(line.as_deref());
                let call = calls.find(|call| all.iter().any(|text| is_like(call, text)));
                call.map(|call| format!("a call like {call}"))
            }
            _ => None,
        }
    }

    fn sent(&mut self, stops: &Stops, size: u64) -> Option<String> {
        self.sent += size;
        (self.sent > stops.sent).then(|| format!("sent more than {} bytes", stops.sent))
    }
}

/// `2026-12-26T04:43:30Z`
fn time(seconds: u64) -> String {
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    // Days since 0000-03-01, as years that begin in March.
    let days = days + 719_468;
    let era = days / 146_097;
    let day = days % 146_097;
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let date = day - (153 * month + 2) / 5 + 1;
    let (month, next) = if month < 10 {
        (month + 3, 0)
    } else {
        (month - 9, 1)
    };
    let year = era * 400 + year + next;
    let (hour, minute, second) = (rest / 3600, rest / 60 % 60, rest % 60);
    format!("{year:04}-{month:02}-{date:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Finds what the model said and which tools it called in the body of one answer.
#[derive(Default)]
pub struct Answer {
    is_stream: bool,
    line: Vec<u8>,
    blocks: HashMap<u64, (Value, String)>,
}

impl Answer {
    pub fn new(content_type: &str) -> Self {
        Self {
            is_stream: content_type.starts_with("text/event-stream"),
            ..Self::default()
        }
    }

    pub fn see(&mut self, bytes: &[u8], event: &mut impl FnMut(&str, Value)) {
        if !self.is_stream {
            self.line.extend_from_slice(bytes);
            return;
        }
        for part in bytes.split_inclusive(|byte| *byte == b'\n') {
            self.line.extend_from_slice(part);
            if part.ends_with(b"\n") {
                let line = std::mem::take(&mut self.line);
                if let Some(data) = line.strip_prefix(b"data:")
                    && let Ok(value) = serde_json::from_slice(data)
                {
                    self.data(&value, event);
                }
            }
        }
    }

    pub fn end(self, event: &mut impl FnMut(&str, Value)) {
        // An answer in one piece.
        if let Ok(value) = serde_json::from_slice::<Value>(&self.line)
            && let Some(blocks) = value["content"].as_array()
        {
            blocks.iter().for_each(|block| emit(block, "", event));
        }
        // One that broke off: the program may have used what came.
        for (block, text) in self.blocks.values() {
            emit(block, text, event);
        }
    }

    fn data(&mut self, value: &Value, event: &mut impl FnMut(&str, Value)) {
        let index = value["index"].as_u64().unwrap_or(0);
        match value["type"].as_str() {
            Some("content_block_start") => {
                let block = value["content_block"].clone();
                self.blocks.insert(index, (block, String::new()));
            }
            Some("content_block_delta") => {
                if let Some((_, text)) = self.blocks.get_mut(&index) {
                    let delta = &value["delta"];
                    let more = delta["partial_json"].as_str().or(delta["text"].as_str());
                    text.push_str(more.unwrap_or_default());
                }
            }
            Some("content_block_stop") => {
                if let Some((block, text)) = self.blocks.remove(&index) {
                    emit(&block, &text, event);
                }
            }
            _ => {}
        }
    }
}

fn emit(block: &Value, text: &str, event: &mut impl FnMut(&str, Value)) {
    match block["type"].as_str() {
        Some("text") => {
            let text = block["text"].as_str().unwrap_or_default().to_owned() + text;
            event("said", json!({ "text": text }));
        }
        Some(kind) if kind.ends_with("tool_use") => {
            let input = if text.is_empty() {
                block["input"].clone()
            } else {
                serde_json::from_str(text).unwrap_or_else(|_| text.into())
            };
            event("call", json!({ "tool": block["name"], "input": input }));
        }
        _ => {}
    }
}

/// One line of a log for a person.
pub fn show(line: &str) -> Option<String> {
    let value: Value = serde_json::from_str(line).ok()?;
    let mut rest = value.as_object()?.clone();
    let time = rest.remove("time")?;
    let kind = rest.remove("event")?;
    let text = match kind.as_str()? {
        "said" => rest["text"].as_str()?.to_owned(),
        "exec" => {
            let args = rest["args"].as_array()?.iter().filter_map(Value::as_str);
            let root = if rest["root"] == true { "(root) " } else { "" };
            root.to_owned() + &args.collect::<Vec<_>>().join(" ")
        }
        _ => {
            let words = rest.iter().map(|(name, value)| match value {
                Value::String(text) => format!("{name}={text}"),
                Value::Object(all) if all.contains_key("command") => {
                    all["command"].as_str().unwrap_or_default().to_owned()
                }
                other => format!("{name}={other}"),
            });
            words.collect::<Vec<_>>().join("  ")
        }
    };
    // The text of a box must not move the cursor of the user.
    let clean = |c: char| if c.is_control() { ' ' } else { c };
    let text: String = text.chars().map(clean).take(300).collect();
    Some(format!("{}  {:8} {text}", time.as_str()?, kind.as_str()?))
}

// --- the log ---

pub struct Log {
    file: Mutex<File>,
    counts: Mutex<Counts>,
    stops: Stops,
    kill: Box<dyn Fn() + Send + Sync>,
}

impl Log {
    pub fn new(
        path: &Path,
        stops: Stops,
        kill: Box<dyn Fn() + Send + Sync>,
    ) -> Result<Self, String> {
        let mut options = OpenOptions::new();
        let file = options.create(true).append(true).mode(0o600).open(path);
        Ok(Self {
            file: Mutex::new(file.map_err(|err| format!("{}: {err}", path.display()))?),
            counts: Mutex::default(),
            stops,
            kill,
        })
    }

    /// Whether the box may go on.
    pub fn event(&self, kind: &str, what: Value) -> bool {
        self.write(kind, &what);
        let why = match self.counts.lock() {
            Ok(mut counts) => counts.why(&self.stops, Instant::now(), kind, &what),
            Err(_) => Some("the counts are broken".into()),
        };
        let goes = why.is_none();
        self.stop(why);
        goes
    }

    pub fn sent(&self, size: u64) {
        let why = match self.counts.lock() {
            Ok(mut counts) => counts.sent(&self.stops, size),
            Err(_) => Some("the counts are broken".into()),
        };
        self.stop(why);
    }

    fn stop(&self, why: Option<String>) {
        if let Some(why) = why {
            self.write("stopped", &json!({ "why": why }));
            (self.kill)();
        }
    }

    fn write(&self, kind: &str, what: &Value) {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let mut line = json!({ "time": time(now.unwrap_or_default().as_secs()), "event": kind });
        if let (Some(line), Some(what)) = (line.as_object_mut(), what.as_object()) {
            line.extend(what.clone());
        }
        let done = self
            .file
            .lock()
            .map(|mut file| file.write_all(format!("{line}\n").as_bytes()));
        // No box without a log.
        if !matches!(done, Ok(Ok(()))) {
            (self.kill)();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_calls_of_the_model_are_found() {
        let start = r#"{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","name":"Bash","input":{}}}"#;
        let one = r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"command\":\"echo "}}"#;
        let two = r#"{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"\\\"a\\\"\"}"}}"#;
        let stop = r#"{"type":"content_block_stop","index":1}"#;
        let text: String = [start, one, two, stop]
            .iter()
            .map(|data| format!("event: x\ndata: {data}\n\n"))
            .collect();
        let expected = json!({"tool": "Bash", "input": {"command": "echo \"a\""}});
        // In each way that the bytes can come.
        for size in [1, 7, 1000] {
            let mut answer = Answer::new("text/event-stream; charset=utf-8");
            let mut all = Vec::new();
            let mut event = |kind: &str, what| all.push((kind.to_owned(), what));
            text.as_bytes()
                .chunks(size)
                .for_each(|part| answer.see(part, &mut event));
            answer.end(&mut event);
            assert_eq!(all, [("call".to_owned(), expected.clone())]);
        }
        let mut answer = Answer::new("application/json");
        let mut all = Vec::new();
        let body = br#"{"content":[{"type":"text","text":"hi"},{"type":"tool_use","name":"Read","input":{"a":1}}]}"#;
        answer.see(body, &mut |_, _| {});
        answer.end(&mut |kind, _| all.push(kind.to_owned()));
        assert_eq!(all, ["said", "call"]);
    }

    #[test]
    fn a_box_stops_at_its_limits() {
        let stops = Stops::of("# mine\nrefused = 2\nsent = 1k\ncall = *rm -rf /p*\n").unwrap();
        assert_eq!((stops.sent, stops.secrets), (1024, 30));
        let mut counts = Counts::default();
        let now = Instant::now();
        let mut refused = |seconds| {
            let now = now + Duration::from_secs(seconds);
            counts.why(&stops, now, "refused", &Value::Null).is_some()
        };
        assert_eq!(
            [0, 1, 90, 91, 92].map(&mut refused),
            [false, false, false, false, true]
        );
        let mut call = |text: &str| {
            let what = json!({"tool": "Bash", "input": {"command": text}});
            counts.why(&stops, now, "call", &what).is_some()
        };
        assert!(call("cd /w; rm -rf /p/x") && !call("rm -rf /w/target"));
        assert!(counts.sent(&stops, 1024).is_none() && counts.sent(&stops, 1).is_some());
        for wrong in ["refused = x", "refuse = 1", "call =", "x"] {
            assert!(Stops::of(wrong).is_err(), "{wrong}");
        }
        assert!(is_like("a*b*c", "a1b2c") && !is_like("a*b*c", "a1c") && is_like("a", "a"));
    }

    #[test]
    fn a_time_is_a_date() {
        assert_eq!(time(0), "1970-01-01T00:00:00Z");
        assert_eq!(time(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(time(1_798_260_210), "2026-12-26T04:43:30Z");
    }
}
