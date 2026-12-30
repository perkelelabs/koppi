//! What a koppi did: one JSON line for each event, written outside, where the koppi cannot change it.
//! A koppi that goes over a limit (`Stops`) is killed.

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
}

impl Default for Stops {
    fn default() -> Self {
        Self {
            refused: 100,
            secrets: 30,
            sent: 1 << 30,
        }
    }
}

/// Counts events, and says why the koppi has to stop.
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
    fn why(&mut self, stops: &Stops, now: Instant, kind: &str) -> Option<String> {
        match kind {
            "refused" => (in_a_minute(&mut self.refused, now) > stops.refused)
                .then(|| format!("more than {} refused in a minute", stops.refused)),
            "secret" => (in_a_minute(&mut self.secrets, now) > stops.secrets)
                .then(|| format!("more than {} secrets in a minute", stops.secrets)),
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
    // The text of a koppi must not move the cursor of the user.
    let clean = |c: char| if c.is_control() { ' ' } else { c };
    let text: String = text.chars().map(clean).take(300).collect();
    Some(format!("{}  {:8} {text}", time.as_str()?, kind.as_str()?))
}

/// The seconds of `2026-12-26T04:43:30Z`.
fn seconds(time: &str) -> Option<i64> {
    let mut parts = time.split(|c: char| !c.is_ascii_digit());
    let mut next = || parts.next()?.parse::<i64>().ok();
    let (year, month, day) = (next()?, next()?, next()?);
    let (hour, minute, second) = (next()?, next()?, next()?);
    // As years that begin in March, like `time`.
    let (year, month) = if month > 2 {
        (year, month - 3)
    } else {
        (year - 1, month + 9)
    };
    let days = 365 * year + year / 4 - year / 100 + year / 400 + (153 * month + 2) / 5 + day - 1;
    Some((days - 719_468) * 86_400 + hour * 3600 + minute * 60 + second)
}

/// A time of the log on the clock of the user: `30.12. 17:50`.
fn local(time: &str) -> Option<String> {
    let seconds = seconds(time)?;
    // SAFETY: all zero is a valid `tm`, and both pointers are to values that live here.
    let clock = unsafe {
        let mut clock: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&raw const seconds, &raw mut clock).is_null() {
            return None;
        }
        clock
    };
    let (day, month) = (clock.tm_mday, clock.tm_mon + 1);
    Some(format!(
        "{day}.{month}. {:02}:{:02}",
        clock.tm_hour, clock.tm_min
    ))
}

/// The answers of the judge in one log, for the user: when, and in words. `short` is for the name of a project.
pub fn answers(log: &str, short: impl Fn(&str) -> String) -> Vec<(String, String)> {
    let is_one = |line: &&str| {
        ["start", "judge", "answer"]
            .iter()
            .any(|kind| line.contains(kind))
    };
    let all: Vec<Value> = log
        .lines()
        .filter(is_one)
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let clean = |value: &Value| -> String {
        let text = value.as_str().unwrap_or_default().chars();
        text.map(|c| if c.is_control() { ' ' } else { c }).collect()
    };
    let start = all.iter().find(|each| each["event"] == "start");
    let project = start.map_or(String::new(), |start| short(&clean(&start["project"])));
    let mut out = Vec::new();
    for (index, each) in all
        .iter()
        .enumerate()
        .filter(|(_, each)| each["event"] == "judge")
    {
        // Until the same comes again, an answer of the user belongs to this one.
        let answer = all[index + 1..]
            .iter()
            .filter(|other| other["what"] == each["what"])
            .find(|other| other["event"] == "judge" || other["event"] == "answer")
            .filter(|other| other["event"] == "answer");
        let verdict = match each["verdict"].as_str() {
            Some("allow") => "ALLOWED",
            Some("deny") => "DENIED",
            _ => match answer.and_then(|answer| answer["said"].as_str()) {
                Some("yes") => "ASKED YOU, you said yes",
                Some("session") => "ASKED YOU, you said yes until that koppi ends",
                Some("no") => "ASKED YOU, you said no",
                Some(_) => "ASKED YOU, nobody answered",
                None => "ASKED YOU",
            },
        };
        let what = clean(&each["what"]);
        let (kind, rest) = what.split_once(' ').unwrap_or((&what, ""));
        let (what, wanted) = match (kind, rest.split_once(" -- ")) {
            ("run", Some((why, command))) => (format!("run {command}"), why),
            ("net", _) => (format!("reach {rest}"), ""),
            ("repo", _) => (format!("read and change the GitHub repository {rest}"), ""),
            _ => (what.clone(), ""),
        };
        let time = clean(&each["time"]);
        let when = local(&time).unwrap_or_else(|| time.clone());
        let mut text = format!("{when}  {verdict}\n  {project}\n  {what}\n");
        if !wanted.is_empty() {
            text += &format!("  Agent: {wanted}\n");
        }
        text += &format!(
            "  Judge: {} ({})\n",
            clean(&each["why"]),
            clean(&each["by"])
        );
        out.push((time, text));
    }
    out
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

    /// Whether the koppi may go on.
    pub fn event(&self, kind: &str, what: Value) -> bool {
        self.write(kind, &what);
        let why = match self.counts.lock() {
            Ok(mut counts) => counts.why(&self.stops, Instant::now(), kind),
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
        // No koppi without a log.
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
        let stops = Stops {
            refused: 2,
            sent: 1024,
            ..Stops::default()
        };
        let mut counts = Counts::default();
        let now = Instant::now();
        let mut refused = |seconds| {
            let now = now + Duration::from_secs(seconds);
            counts.why(&stops, now, "refused").is_some()
        };
        assert_eq!(
            [0, 1, 90, 91, 92].map(&mut refused),
            [false, false, false, false, true]
        );
        assert!(counts.sent(&stops, 1024).is_none() && counts.sent(&stops, 1).is_some());
    }

    #[test]
    fn a_time_is_a_date() {
        assert_eq!(time(0), "1970-01-01T00:00:00Z");
        assert_eq!(time(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(time(1_798_260_210), "2026-12-26T04:43:30Z");
    }

    #[test]
    fn the_answers_of_the_judge_are_in_words() {
        for at in [0, 951_782_399, 951_782_400, 1_798_645_859, 1_830_297_599] {
            assert_eq!(seconds(&time(at)), Some(at.cast_signed()), "{at}");
        }
        let log = r#"{"time":"2026-12-30T15:00:00Z","event":"start","project":"/home/me/dev/shop"}
{"time":"2026-12-30T15:50:59Z","event":"judge","by":"codex","verdict":"allow","what":"run install it -- ./build.sh install","why":"It is \u001b[2Kfine."}
{"time":"2026-12-30T15:51:00Z","event":"exec","args":["grep","judge"]}
{"time":"2026-12-30T15:52:00Z","event":"judge","by":"agy","verdict":"ask","what":"repo me/a","why":"Unclear."}
{"time":"2026-12-30T15:53:00Z","event":"answer","what":"repo me/a","said":"no"}
{"time":"2026-12-30T15:54:00Z","event":"judge","by":"agy","verdict":"ask","what":"repo me/a","why":"Unclear."}"#;
        let all = answers(log, |name| name.replace("/home/me", "~"));
        assert_eq!(all.len(), 3);
        assert!(all[0].1.ends_with(
            "  ALLOWED\n  ~/dev/shop\n  run ./build.sh install\n  Agent: install it\n  Judge: It is  [2Kfine. (codex)\n"
        ));
        assert!(all[1].1.contains("ASKED YOU, you said no\n"));
        assert!(
            all[2].1.contains("ASKED YOU\n"),
            "that answer was for the one before"
        );
    }
}
