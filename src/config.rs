//! `preferences.json` and the folder it lives in, `~/.config/lovense-webserver-direct/`. The rules are those of the DG-LAB
//! console: directories 0700 and files 0600, atomic writes, a `.bak` of the last good file, and an unreadable file is moved
//! aside rather than overwritten. Values out of range are clamped on load.

use std::{
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::hold::HoldSettings;
use crate::model::{LEVEL_MAX, Model};

pub const APP: &str = "lovense-webserver-direct";
pub const DEFAULT_PORT: u16 = 4100;
/// The shortest silence the watchdog accepts, in seconds.
pub const MIN_SILENT_SECS: u32 = 6;
/// The longest a toy may be offline before it is folded away: a week.
pub const MAX_FOLD_MINS: u32 = 7 * 24 * 60;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Prefs {
    pub version: u32,
    pub port: u16,
    /// "all" (or "0.0.0.0": every network interface, the default), "wifi", "loopback", or an address.
    pub bind: Vec<String>,
    /// When set, every API request must send `Authorization: Bearer <token>`.
    pub token: Option<String>,
    pub ui: Ui,
    pub toys: Vec<ToyConf>,
    pub links: Vec<LinkConf>,
    pub safety: Safety,
    /// What the Defer and Cooldown buttons do.
    pub holds: HoldSettings,
    pub log: LogConf,
    pub library: Index,
    /// Whether the built-in waveforms and patterns have been written once; deleting them later sticks.
    pub seeded_defaults: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Ui {
    pub theme: String,
    pub lib_dur: u32,
    /// Minutes a toy may be offline before the page folds it away; 0 means never.
    pub fold_offline_mins: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToyConf {
    pub id: String,
    pub name: String,
    pub model: Model,
    #[serde(default = "default_max")]
    pub max_level: u8,
    /// Which entry of `links` reaches it.
    #[serde(default = "local")]
    pub link: String,
    pub address: String,
    /// Connect at start and reconnect when the link drops.
    #[serde(default = "yes")]
    pub auto_connect: bool,
    /// Where the toy is being used: a name in `placements.json`, whose limit caps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<String>,
    /// Whether it carries on by itself when its link comes back after dropping while it was playing. Off unless asked for.
    #[serde(default, skip_serializing_if = "Resume::is_default")]
    pub resume: Resume,
}

/// What one toy does when its link drops while its playlist is playing and then comes back.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Resume {
    pub on: bool,
    /// It only carries on if the link is back within this many seconds; later, it stays stopped.
    pub within_secs: u32,
    /// Seconds it takes to climb from nothing back to the level it was playing at.
    pub ramp_secs: u32,
}

impl Default for Resume {
    fn default() -> Self {
        Resume { on: false, within_secs: 60, ramp_secs: 5 }
    }
}

impl Resume {
    pub const WITHIN_MAX: u32 = 3600;
    pub const RAMP_MAX: u32 = 120;
    pub fn is_default(&self) -> bool {
        *self == Resume::default()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LinkConf {
    pub id: String,
    pub kind: String,
    /// For `bluez`: the adapter's address (hci numbering can change, the address does not). Empty means the first adapter.
    #[serde(default)]
    pub adapter: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Safety {
    pub stop_on_start: bool,
    pub keep_awake: bool,
    /// Seconds a connected toy may go without answering before the program reconnects it; 0 turns the watchdog off.
    pub silent_secs: u32,
    /// Seconds without an answer, in all, before a toy that was running is treated as an emergency and every toy is stopped.
    pub escalate_secs: u32,
    /// Allows a session to start while the program listens beyond this computer and no access token is set.
    pub allow_open_access: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LogConf {
    pub max_total_mb: u64,
    pub max_file_mb: u64,
    /// Where each Backoff, Defer and Cooldown press is recorded, one JSON line each, for an audit to read. A leading `~/`
    /// is the home folder; empty turns it off. Not used with `--sim` unless `--events-file` says so.
    pub events_file: String,
    /// Where the placement of each toy that has one is written, for an audit to read at the start of a session. A leading `~/`
    /// is the home folder; empty turns it off. Not used with `--sim` unless `--placement-file` says so.
    pub placement_file: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Index {
    pub waveforms: Vec<Entry>,
    pub patterns: Vec<Entry>,
    pub playlists: Vec<Entry>,
    pub sessions: Vec<Entry>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    pub slug: String,
}

fn default_max() -> u8 {
    LEVEL_MAX
}
fn local() -> String {
    "local".into()
}
fn yes() -> bool {
    true
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            version: 1,
            port: DEFAULT_PORT,
            bind: vec!["0.0.0.0".into()],
            token: None,
            ui: Ui::default(),
            toys: vec![],
            links: vec![LinkConf { id: "local".into(), kind: "bluez".into(), adapter: String::new() }],
            safety: Safety::default(),
            holds: HoldSettings::default(),
            log: LogConf::default(),
            library: Index::default(),
            seeded_defaults: false,
        }
    }
}
impl Default for Ui {
    fn default() -> Self {
        Ui { theme: "system".into(), lib_dur: 30, fold_offline_mins: 60 }
    }
}
impl Default for Safety {
    fn default() -> Self {
        Safety { stop_on_start: true, keep_awake: true, silent_secs: 10, escalate_secs: 30, allow_open_access: false }
    }
}
impl Default for LogConf {
    fn default() -> Self {
        LogConf { max_total_mb: 100, max_file_mb: 10, events_file: "~/.denial/lovense-events.jsonl".into(), placement_file: "~/.denial/placement_session_metadata.json".into() }
    }
}

impl Prefs {
    /// Puts every value back in range. Called after loading and after any change.
    pub fn clamp(&mut self) {
        self.version = 1;
        self.holds.sanitize();
        if self.port == 0 {
            self.port = DEFAULT_PORT;
        }
        if self.bind.is_empty() {
            self.bind = vec!["127.0.0.1".into()];
        }
        if !matches!(self.ui.theme.as_str(), "system" | "light" | "dark") {
            self.ui.theme = "system".into();
        }
        self.ui.lib_dur = self.ui.lib_dur.clamp(5, 600);
        self.ui.fold_offline_mins = self.ui.fold_offline_mins.min(MAX_FOLD_MINS);
        // the program asks every toy something every few seconds, so a shorter silence than this is only a slow reply
        if self.safety.silent_secs != 0 {
            self.safety.silent_secs = self.safety.silent_secs.clamp(MIN_SILENT_SECS, 120);
        }
        self.safety.escalate_secs = self.safety.escalate_secs.clamp(self.safety.silent_secs + 5, 600);
        self.log.max_total_mb = self.log.max_total_mb.clamp(10, 5000);
        self.log.max_file_mb = self.log.max_file_mb.clamp(1, self.log.max_total_mb / 2);
        if self.token.as_deref().is_some_and(str::is_empty) {
            self.token = None;
        }
        for t in &mut self.toys {
            t.max_level = t.max_level.min(LEVEL_MAX);
        }
        if self.links.is_empty() {
            self.links.push(LinkConf { id: "local".into(), kind: "bluez".into(), adapter: String::new() });
        }
    }
}

/// The folder where everything is saved.
#[derive(Clone, Debug)]
pub struct ConfigDir {
    pub root: PathBuf,
}

impl ConfigDir {
    /// `$XDG_CONFIG_HOME/lovense-webserver-direct`, else `~/.config/lovense-webserver-direct`.
    pub fn default_path() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()).map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
        Some(base.join(APP))
    }

    /// Opens (and creates, with the right permissions) the folder and its sub-folders.
    pub fn open(root: PathBuf) -> std::io::Result<ConfigDir> {
        let d = ConfigDir { root };
        for p in [&d.root, &d.sessions(), &d.root.join("library"), &d.library("waveforms"), &d.library("patterns"), &d.library("playlists")] {
            fs::DirBuilder::new().recursive(true).mode(0o700).create(p)?;
        }
        Ok(d)
    }
    pub fn prefs_path(&self) -> PathBuf {
        self.root.join("preferences.json")
    }
    pub fn placements_path(&self) -> PathBuf {
        self.root.join("placements.json")
    }
    pub fn workspace_path(&self) -> PathBuf {
        self.root.join("workspace.json")
    }
    pub fn sessions(&self) -> PathBuf {
        self.root.join("sessions")
    }
    pub fn library(&self, kind: &str) -> PathBuf {
        self.root.join("library").join(kind)
    }

    /// Loads the preferences. A missing file gives the defaults; an unreadable one is moved aside and the defaults are used.
    pub fn load_prefs(&self) -> Prefs {
        let path = self.prefs_path();
        let mut prefs = match fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<Prefs>(&bytes) {
                Ok(p) => p,
                Err(e) => {
                    let aside = path.with_file_name(format!("preferences.json.corrupt-{}", unix_secs()));
                    warn!("preferences.json cannot be read ({e}); moved to {} and starting with the defaults", aside.display());
                    let _ = fs::rename(&path, &aside);
                    Prefs::default()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Prefs::default(),
            Err(e) => {
                warn!("preferences.json cannot be opened ({e}); using the defaults for this run");
                Prefs::default()
            }
        };
        prefs.clamp();
        prefs
    }

    /// Saves the preferences, keeping the previous file as `preferences.json.bak`.
    pub fn save_prefs(&self, prefs: &Prefs) -> std::io::Result<()> {
        let path = self.prefs_path();
        if path.exists() {
            let _ = fs::copy(&path, path.with_file_name("preferences.json.bak"));
        }
        let mut bytes = serde_json::to_vec_pretty(prefs)?;
        bytes.push(b'\n');
        atomic_write(&path, &bytes)
    }
}

pub fn unix_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Writes a file so that a reader never sees half of it: to a temporary name in the same folder, then renamed over the target.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let tmp = dir.join(format!(".{}.tmp", path.file_name().and_then(|n| n.to_str()).unwrap_or("file")));
    {
        let mut f = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
    fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("lwd-test-{}-{}-{}", name, std::process::id(), unix_secs()));
        let _ = fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn creates_private_folders() {
        let root = tmp("dirs");
        let d = ConfigDir::open(root.clone()).unwrap();
        for p in [d.root.clone(), d.sessions(), d.library("waveforms"), d.library("patterns"), d.library("playlists")] {
            assert_eq!(fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o700, "{}", p.display());
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn round_trip_keeps_backup_and_mode() {
        let root = tmp("rt");
        let d = ConfigDir::open(root.clone()).unwrap();
        let mut p = d.load_prefs();
        assert_eq!(p.port, 4100);
        p.ui.theme = "dark".into();
        d.save_prefs(&p).unwrap();
        p.port = 4200;
        d.save_prefs(&p).unwrap();
        assert!(root.join("preferences.json.bak").exists());
        assert_eq!(fs::metadata(d.prefs_path()).unwrap().permissions().mode() & 0o777, 0o600);
        let q = d.load_prefs();
        assert_eq!((q.port, q.ui.theme.as_str()), (4200, "dark"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn corrupt_file_is_moved_aside() {
        let root = tmp("bad");
        let d = ConfigDir::open(root.clone()).unwrap();
        fs::write(d.prefs_path(), "{ not json").unwrap();
        let p = d.load_prefs();
        assert_eq!(p.port, 4100);
        assert!(!d.prefs_path().exists());
        let n = fs::read_dir(&root).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("preferences.json.corrupt-")).count();
        assert_eq!(n, 1);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn it_listens_on_every_address_unless_told_otherwise() {
        assert_eq!(Prefs::default().bind, ["0.0.0.0"]);
    }

    #[test]
    fn values_are_clamped() {
        let root = tmp("clamp");
        let d = ConfigDir::open(root.clone()).unwrap();
        fs::write(d.prefs_path(), r#"{"port":0,"bind":[],"ui":{"theme":"pink","libDur":1},"token":"","toys":[{"id":"a","name":"A","model":"hush","maxLevel":99,"address":"x"}]}"#).unwrap();
        let p = d.load_prefs();
        assert_eq!((p.port, p.bind.len(), p.ui.theme.as_str(), p.ui.lib_dur), (4100, 1, "system", 5));
        assert!(p.token.is_none());
        assert_eq!(p.toys[0].max_level, 20);
        assert!(p.toys[0].auto_connect);
        let _ = fs::remove_dir_all(root);
    }
}
