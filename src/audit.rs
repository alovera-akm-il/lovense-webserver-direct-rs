//! A record of what a person asked the toys to do, for something else to read later (a compliance audit, say).
//!
//! One JSON object per line is appended to a file, in the same shape as the other `.jsonl` files in `~/.denial`: an ISO
//! `ts` in UTC first, then `source` and `event`, then whatever the event adds. The file is never rotated or trimmed
//! here, and a write that fails is reported once and then ignored: keeping the record must never stop a toy.

use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};
use tracing::warn;

use crate::logging::utc_stamp;

pub const SOURCE: &str = "lovense-webserver-direct";

#[derive(Default)]
struct State {
    path: Option<PathBuf>,
    /// A write has failed and nothing has worked since.
    reported: bool,
}

/// Where events go, if anywhere.
#[derive(Default)]
pub struct EventLog {
    state: Mutex<State>,
}

impl EventLog {
    pub fn off() -> Self {
        Self::default()
    }

    pub fn set_path(&self, path: Option<PathBuf>) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.path = path;
        s.reported = false;
    }

    pub fn path(&self) -> Option<PathBuf> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).path.clone()
    }

    /// Appends one event. `fields` is a JSON object whose entries follow `ts`, `source` and `event`.
    pub fn record(&self, event: &str, fields: Value) {
        self.write_at(SystemTime::now(), event, fields);
    }

    fn write_at(&self, now: SystemTime, event: &str, fields: Value) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(path) = s.path.clone() else { return };
        // written by hand so that `ts` comes first, which a map of JSON values would not keep
        let mut text = format!("{{\"ts\":{},\"source\":{},\"event\":{}", json!(iso_utc(now)), json!(SOURCE), json!(event));
        if let Value::Object(f) = fields {
            for (k, v) in f.iter().filter(|(k, _)| !matches!(k.as_str(), "ts" | "source" | "event")) {
                text.push_str(&format!(",{}:{v}", json!(k)));
            }
        }
        text.push_str("}\n");
        let r = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| OpenOptions::new().create(true).append(true).open(&path))
            // one write, so that a reader never sees half a line
            .and_then(|mut f| f.write_all(text.as_bytes()));
        match r {
            Ok(()) => s.reported = false,
            Err(e) if !s.reported => {
                s.reported = true;
                warn!("cannot write the event record {}: {e}", path.display());
            }
            Err(_) => {}
        }
    }
}

#[derive(Default)]
struct FileState {
    path: Option<PathBuf>,
    /// What was last written to `path`, so that an unchanged answer is not written again.
    last: Option<Value>,
    reported: bool,
}

/// A small file that always says what is true now (unlike the event record, which only grows): the placement each toy is
/// in, for an audit to read when a session starts. Written whole and put in place in one step, so a reader never sees half.
#[derive(Default)]
pub struct PlacementFile {
    state: Mutex<FileState>,
}

impl PlacementFile {
    pub fn off() -> Self {
        Self::default()
    }

    pub fn set_path(&self, path: Option<PathBuf>) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.path = path;
        s.last = None;
        s.reported = false;
    }

    pub fn path(&self) -> Option<PathBuf> {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).path.clone()
    }

    /// Writes `now` if it differs from what was last written, or whatever it is if `force` (a session is starting, and the
    /// file's own time should say so). A failure is reported once and never holds anything up.
    pub fn write(&self, now: &Value, force: bool) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(path) = s.path.clone() else { return };
        if !force && s.last.as_ref() == Some(now) {
            return;
        }
        let mut bytes = serde_json::to_vec_pretty(now).unwrap_or_else(|_| b"{}".to_vec());
        bytes.push(b'\n');
        let r = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| crate::config::atomic_write(&path, &bytes));
        match r {
            Ok(()) => {
                s.last = Some(now.clone());
                s.reported = false;
            }
            Err(e) if !s.reported => {
                s.reported = true;
                warn!("cannot write the placement file {}: {e}", path.display());
            }
            Err(_) => {}
        }
    }
}

/// `2026-12-17T20:49:34.946865+00:00`, the way Python writes `datetime.isoformat()` for UTC.
pub fn iso_utc(t: SystemTime) -> String {
    let d = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    let s = utc_stamp(d.as_secs()); // YYYYMMDD-HHMMSS
    format!("{}-{}-{}T{}:{}:{}.{:06}+00:00", &s[0..4], &s[4..6], &s[6..8], &s[9..11], &s[11..13], &s[13..15], d.subsec_micros())
}

/// A path with a leading `~/` made into the home folder. Empty (or no home to put it in) means none.
pub fn expand_home(p: &str) -> Option<PathBuf> {
    let p = p.trim();
    if p.is_empty() {
        return None;
    }
    match p.strip_prefix("~/") {
        Some(rest) => std::env::var_os("HOME").filter(|h| !h.is_empty()).map(|h| PathBuf::from(h).join(rest)),
        None => Some(PathBuf::from(p)),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lovense-audit-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn the_placement_file_says_what_is_true_and_is_written_again_only_when_it_changes_or_forced() {
        let dir = scratch("placements");
        let path = dir.join("nested").join("placement_session_metadata.json");
        let f = PlacementFile::off();
        let a = json!({"edger": {"placement": "inner", "standing_max": 13}});
        f.write(&a, false);
        assert!(!path.exists(), "nothing is written until there is a file to write");
        f.set_path(Some(path.clone()));
        f.write(&a, false);
        assert_eq!(serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap(), a);
        // unchanged: left alone (a mark in the file would be gone if it were written again)
        fs::write(&path, "marked").unwrap();
        f.write(&a, false);
        assert_eq!(fs::read_to_string(&path).unwrap(), "marked");
        f.write(&a, true);
        assert_eq!(serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap(), a, "forced: a session is starting");
        // changed, to nothing at all: an empty object, so that an old answer cannot be mistaken for a current one
        f.write(&json!({}), false);
        assert_eq!(serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap(), json!({}));
        assert!(fs::read_to_string(&path).unwrap().ends_with('\n'));
        // no half-written copy is left behind
        let left: Vec<_> = fs::read_dir(path.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, ["placement_session_metadata.json"]);
        f.set_path(None);
        fs::remove_file(&path).unwrap();
        f.write(&a, true);
        assert!(!path.exists(), "off means off");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_placement_file_that_cannot_be_written_never_stops_anything() {
        let dir = scratch("placements-fail");
        fs::create_dir_all(&dir).unwrap();
        let blocker = dir.join("file");
        fs::write(&blocker, "x").unwrap();
        let f = PlacementFile::off();
        f.set_path(Some(blocker.join("inside").join("p.json"))); // a folder cannot be made under a file
        f.write(&json!({}), true);
        f.write(&json!({}), true);
        assert!(f.path().is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn time_is_written_like_python_does() {
        let t = UNIX_EPOCH + Duration::new(1_765_999_774, 946_865_000);
        assert_eq!(iso_utc(t), "2025-12-17T19:29:34.946865+00:00");
        assert_eq!(iso_utc(UNIX_EPOCH), "1970-01-01T00:00:00.000000+00:00");
    }

    #[test]
    fn each_event_is_one_line_that_is_added_to_the_file() {
        let dir = scratch("lines");
        let path = dir.join("nested").join("events.jsonl");
        let log = EventLog::off();
        log.record("backoff", json!({"toy": "a"})); // off: nothing happens
        assert!(!path.exists());
        log.set_path(Some(path.clone()));
        log.record("backoff", json!({"toy": "a", "base": [8, 5]}));
        log.record("cooldown", json!({"toy": "b"}));
        let text = fs::read_to_string(&path).unwrap();
        let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["event"], "backoff");
        assert_eq!(lines[0]["source"], SOURCE);
        assert_eq!(lines[0]["base"], json!([8, 5]));
        assert!(lines[0]["ts"].as_str().unwrap().ends_with("+00:00"));
        assert_eq!(lines[1]["toy"], "b");
        // `ts` comes first, as in the other files in ~/.denial
        assert!(text.starts_with("{\"ts\":"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_that_cannot_be_written_does_not_stop_anything() {
        let dir = scratch("bad");
        fs::create_dir_all(&dir).unwrap();
        let log = EventLog::off();
        log.set_path(Some(dir.clone())); // a folder, not a file
        log.record("backoff", json!({}));
        log.record("backoff", json!({}));
        assert!(log.state.lock().unwrap().reported);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn home_is_filled_in_and_empty_means_off() {
        assert_eq!(expand_home(""), None);
        assert_eq!(expand_home("  "), None);
        assert_eq!(expand_home("/var/x.jsonl"), Some(PathBuf::from("/var/x.jsonl")));
        if let Some(h) = std::env::var_os("HOME") {
            assert_eq!(expand_home("~/a/b.jsonl"), Some(PathBuf::from(h).join("a/b.jsonl")));
        }
    }
}
