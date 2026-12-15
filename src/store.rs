//! The saved files: waveforms, patterns, playlists and sessions, one JSON file each, named by slug, with an index of them
//! in `preferences.json`. The slug is the permanent id: renaming changes only the name inside the file.

use std::{collections::HashMap, fs, path::PathBuf};

use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use tracing::{info, warn};

use crate::{
    config::{ConfigDir, Entry, Index, Prefs, atomic_write},
    defaults,
    model::*,
};

const MAX_FILE: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Waveforms,
    Patterns,
    Playlists,
    Sessions,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Waveforms, Kind::Patterns, Kind::Playlists, Kind::Sessions];
    pub fn parse(s: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.as_str() == s)
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Waveforms => "waveforms",
            Kind::Patterns => "patterns",
            Kind::Playlists => "playlists",
            Kind::Sessions => "sessions",
        }
    }
    fn dir(self, d: &ConfigDir) -> PathBuf {
        if self == Kind::Sessions { d.sessions() } else { d.library(self.as_str()) }
    }
    fn index(self, i: &mut Index) -> &mut Vec<Entry> {
        match self {
            Kind::Waveforms => &mut i.waveforms,
            Kind::Patterns => &mut i.patterns,
            Kind::Playlists => &mut i.playlists,
            Kind::Sessions => &mut i.sessions,
        }
    }
}

#[derive(Debug)]
pub enum StoreError {
    NotFound(String),
    /// A value that is out of range, the wrong shape, or refers to something that does not exist.
    Invalid(String),
    Conflict(String),
    InUse(Vec<String>),
    UnsupportedPattern(String),
    Io(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::NotFound(s) | StoreError::Invalid(s) | StoreError::Conflict(s) | StoreError::UnsupportedPattern(s) | StoreError::Io(s) => f.write_str(s),
            StoreError::InUse(by) => write!(f, "still used by {}", by.join(", ")),
        }
    }
}
impl std::error::Error for StoreError {}
impl From<std::io::Error> for StoreError {
    fn from(e: std::io::Error) -> Self {
        StoreError::Io(e.to_string())
    }
}

/// What the program remembers between runs besides saved files: the playlists in use (never levels, never running).
#[derive(Clone, Debug, Default, Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Workspace {
    pub version: u32,
    pub length: u32,
    pub toys: Vec<SessionToy>,
}

pub struct Store {
    pub dir: ConfigDir,
    pub prefs: Prefs,
}

impl Store {
    pub fn open(dir: ConfigDir) -> Store {
        let prefs = dir.load_prefs();
        let mut s = Store { dir, prefs };
        s.reconcile();
        s.seed_defaults();
        if let Err(e) = s.save_prefs() {
            warn!("cannot save preferences.json: {e}");
        }
        s
    }

    pub fn save_prefs(&mut self) -> std::io::Result<()> {
        self.prefs.clamp();
        self.dir.save_prefs(&self.prefs)
    }

    pub fn list(&self, kind: Kind) -> Vec<Entry> {
        let i = &self.prefs.library;
        match kind {
            Kind::Waveforms => i.waveforms.clone(),
            Kind::Patterns => i.patterns.clone(),
            Kind::Playlists => i.playlists.clone(),
            Kind::Sessions => i.sessions.clone(),
        }
    }

    fn path(&self, kind: Kind, slug: &str) -> Result<PathBuf, StoreError> {
        if !valid_slug(slug) {
            return Err(StoreError::Invalid(format!("'{slug}' is not a valid name (lower case letters, digits and dashes)")));
        }
        Ok(kind.dir(&self.dir).join(format!("{slug}.json")))
    }

    pub fn exists(&self, kind: Kind, slug: &str) -> bool {
        self.path(kind, slug).map(|p| p.is_file()).unwrap_or(false)
    }

    /// Makes the index match the folders: a file copied in by hand is added, an entry whose file is gone is dropped.
    pub fn reconcile(&mut self) {
        for kind in Kind::ALL {
            let mut found: Vec<Entry> = Vec::new();
            if let Ok(rd) = fs::read_dir(kind.dir(&self.dir)) {
                for e in rd.flatten() {
                    let name = e.file_name().to_string_lossy().to_string();
                    let Some(slug) = name.strip_suffix(".json") else { continue };
                    if !valid_slug(slug) || name.starts_with('.') {
                        continue;
                    }
                    match read_json(&e.path()) {
                        Ok(v) => {
                            let n = v.get("name").and_then(Value::as_str).filter(|s| !s.trim().is_empty()).unwrap_or(slug).to_string();
                            found.push(Entry { name: n, slug: slug.to_string() });
                        }
                        Err(e2) => warn!("{}: {e2}; left alone", e.path().display()),
                    }
                }
            }
            found.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.slug.cmp(&b.slug)));
            *kind.index(&mut self.prefs.library) = found;
        }
    }

    fn seed_defaults(&mut self) {
        if self.prefs.seeded_defaults {
            return;
        }
        self.prefs.seeded_defaults = true;
        // only into empty folders: a library that already has files is the person's own
        if !self.prefs.library.waveforms.is_empty() || !self.prefs.library.patterns.is_empty() {
            return;
        }
        for (slug, w) in defaults::waveforms() {
            let _ = self.put_waveform(slug, w);
        }
        for (slug, p) in defaults::patterns() {
            let _ = self.put_pattern(slug, p);
        }
        info!("wrote the built-in waveforms and patterns");
    }

    pub fn get_raw(&self, kind: Kind, slug: &str) -> Result<Value, StoreError> {
        let p = self.path(kind, slug)?;
        if !p.is_file() {
            return Err(StoreError::NotFound(format!("no {} called '{slug}'", kind.as_str().trim_end_matches('s'))));
        }
        read_json(&p).map_err(StoreError::Invalid)
    }

    pub fn get<T: DeserializeOwned>(&self, kind: Kind, slug: &str) -> Result<T, StoreError> {
        serde_json::from_value(self.get_raw(kind, slug)?).map_err(|e| StoreError::Invalid(format!("{slug}: {e}")))
    }

    fn write<T: Serialize>(&mut self, kind: Kind, slug: &str, name: &str, v: &T) -> Result<(), StoreError> {
        let path = self.path(kind, slug)?;
        let mut bytes = serde_json::to_vec_pretty(v).map_err(|e| StoreError::Invalid(e.to_string()))?;
        bytes.push(b'\n');
        atomic_write(&path, &bytes)?;
        let idx = kind.index(&mut self.prefs.library);
        match idx.iter_mut().find(|e| e.slug == slug) {
            Some(e) => e.name = name.to_string(),
            None => idx.push(Entry { name: name.to_string(), slug: slug.to_string() }),
        }
        idx.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.slug.cmp(&b.slug)));
        self.save_prefs()?;
        Ok(())
    }

    fn check_name(name: &str) -> Result<(), StoreError> {
        if name.trim().is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
            return Err(StoreError::Invalid("a name must be 1 to 80 characters, with no control characters".into()));
        }
        Ok(())
    }

    pub fn put_waveform(&mut self, slug: &str, mut w: Waveform) -> Result<Waveform, StoreError> {
        Self::check_name(&w.name)?;
        w.version = 1;
        if w.samples.is_empty() {
            return Err(StoreError::Invalid("a waveform needs at least one sample".into()));
        }
        w.clamp();
        self.write(Kind::Waveforms, slug, &w.name.clone(), &w)?;
        Ok(w)
    }

    pub fn put_pattern(&mut self, slug: &str, mut p: Pattern) -> Result<Pattern, StoreError> {
        Self::check_name(&p.name)?;
        p.version = 1;
        if p.tracks.is_empty() || p.tracks.len() > 2 {
            return Err(StoreError::Invalid("a pattern has one or two tracks".into()));
        }
        p.clamp();
        for t in &p.tracks {
            if !self.exists(Kind::Waveforms, &t.wf) {
                return Err(StoreError::Invalid(format!("the waveform '{}' does not exist", t.wf)));
            }
        }
        // an edit may not drop a toy type that a saved playlist or session already relies on
        if self.exists(Kind::Patterns, slug) {
            let still = |m: Model| p.toys.contains(&m);
            let mut users = vec![];
            for e in self.list(Kind::Playlists) {
                if let Ok(pl) = self.get::<Playlist>(Kind::Playlists, &e.slug)
                    && !still(pl.model) && pl.items.iter().any(|i| i.pat == slug) {
                        users.push(format!("playlist {}", e.slug));
                    }
            }
            if !users.is_empty() {
                return Err(StoreError::InUse(users));
            }
        }
        self.write(Kind::Patterns, slug, &p.name.clone(), &p)?;
        Ok(p)
    }

    /// Checks that every item's pattern exists and works on `model`.
    pub fn check_items(&self, model: Model, items: &[Item]) -> Result<(), StoreError> {
        let mut cache: HashMap<&str, Pattern> = HashMap::new();
        for it in items {
            if !cache.contains_key(it.pat.as_str()) {
                let p = self.get::<Pattern>(Kind::Patterns, &it.pat).map_err(|e| match e {
                    StoreError::NotFound(_) => StoreError::Invalid(format!("the pattern '{}' does not exist", it.pat)),
                    e => e,
                })?;
                cache.insert(&it.pat, p);
            }
            if !cache[it.pat.as_str()].toys.contains(&model) {
                return Err(StoreError::UnsupportedPattern(format!("the pattern '{}' does not work on {}", it.pat, model.label())));
            }
        }
        Ok(())
    }

    pub fn put_playlist(&mut self, slug: &str, mut p: Playlist) -> Result<Playlist, StoreError> {
        Self::check_name(&p.name)?;
        p.version = 1;
        clamp_items(&mut p.items);
        self.check_items(p.model, &p.items)?;
        self.write(Kind::Playlists, slug, &p.name.clone(), &p)?;
        Ok(p)
    }

    pub fn put_session(&mut self, slug: &str, mut s: SessionFile) -> Result<SessionFile, StoreError> {
        Self::check_name(&s.name)?;
        s.version = 1;
        s.length = s.length.min(MAX_ITEM_SECS);
        for t in &mut s.toys {
            for b in &mut t.base {
                *b = (*b).min(LEVEL_MAX);
            }
            clamp_items(&mut t.items);
        }
        self.write(Kind::Sessions, slug, &s.name.clone(), &s)?;
        Ok(s)
    }

    /// Who refers to this slug, as "kind slug" strings.
    pub fn used_by(&self, kind: Kind, slug: &str) -> Vec<String> {
        let mut out = vec![];
        match kind {
            Kind::Waveforms => {
                for e in self.list(Kind::Patterns) {
                    if let Ok(p) = self.get::<Pattern>(Kind::Patterns, &e.slug)
                        && p.tracks.iter().any(|t| t.wf == slug) {
                            out.push(format!("pattern {}", e.slug));
                        }
                }
            }
            Kind::Patterns => {
                for e in self.list(Kind::Playlists) {
                    if let Ok(p) = self.get::<Playlist>(Kind::Playlists, &e.slug)
                        && p.items.iter().any(|i| i.pat == slug) {
                            out.push(format!("playlist {}", e.slug));
                        }
                }
                for e in self.list(Kind::Sessions) {
                    if let Ok(s) = self.get::<SessionFile>(Kind::Sessions, &e.slug)
                        && s.toys.iter().any(|t| t.items.iter().any(|i| i.pat == slug)) {
                            out.push(format!("session {}", e.slug));
                        }
                }
            }
            Kind::Playlists | Kind::Sessions => {}
        }
        out
    }

    /// Deletes a saved file, unless something saved still refers to it. (The API also refuses while a playlist in use does.)
    pub fn delete(&mut self, kind: Kind, slug: &str) -> Result<(), StoreError> {
        let path = self.path(kind, slug)?;
        if !path.is_file() {
            return Err(StoreError::NotFound(format!("no {} called '{slug}'", kind.as_str().trim_end_matches('s'))));
        }
        let by = self.used_by(kind, slug);
        if !by.is_empty() {
            return Err(StoreError::InUse(by));
        }
        fs::remove_file(&path)?;
        kind.index(&mut self.prefs.library).retain(|e| e.slug != slug);
        self.save_prefs()?;
        Ok(())
    }

    /// Whether this name's slug is free in `kind`.
    pub fn slug_for_new(&self, kind: Kind, name: &str) -> Result<String, StoreError> {
        let slug = slugify(name);
        if self.exists(kind, &slug) {
            return Err(StoreError::Conflict(format!("there is already one called '{slug}'")));
        }
        Ok(slug)
    }

    pub fn load_workspace(&self) -> Workspace {
        match fs::read(self.dir.workspace_path()) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
                warn!("workspace.json cannot be read ({e}); starting empty");
                Workspace::default()
            }),
            Err(_) => Workspace::default(),
        }
    }

    pub fn save_workspace(&self, w: &Workspace) -> std::io::Result<()> {
        let mut b = serde_json::to_vec_pretty(w)?;
        b.push(b'\n');
        atomic_write(&self.dir.workspace_path(), &b)
    }
}

fn read_json(p: &std::path::Path) -> Result<Value, String> {
    let meta = fs::metadata(p).map_err(|e| e.to_string())?;
    if meta.len() > MAX_FILE {
        return Err("the file is too large".into());
    }
    serde_json::from_slice(&fs::read(p).map_err(|e| e.to_string())?).map_err(|e| format!("not valid JSON: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh(name: &str) -> (Store, PathBuf) {
        let root = std::env::temp_dir().join(format!("lwd-store-{}-{}-{}", name, std::process::id(), crate::config::unix_secs()));
        let _ = fs::remove_dir_all(&root);
        (Store::open(ConfigDir::open(root.clone()).unwrap()), root)
    }

    #[test]
    fn seeds_once_and_deletes_stick() {
        let (mut s, root) = fresh("seed");
        assert_eq!(s.list(Kind::Waveforms).len(), 10);
        assert_eq!(s.list(Kind::Patterns).len(), 11);
        s.delete(Kind::Patterns, "alternate").unwrap();
        drop(s);
        let s2 = Store::open(ConfigDir::open(root.clone()).unwrap());
        assert!(!s2.exists(Kind::Patterns, "alternate"));
        assert_eq!(s2.list(Kind::Patterns).len(), 10);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn references_are_checked() {
        let (mut s, root) = fresh("refs");
        // a waveform used by a pattern cannot be deleted
        assert!(matches!(s.delete(Kind::Waveforms, "tide"), Err(StoreError::InUse(_))));
        // a pattern for the wrong toy type is refused in a playlist
        let pl = Playlist { version: 1, name: "Bad".into(), model: Model::Hush, mode: Mode::Loop, items: vec![Item { pat: "alternate".into(), dur: 30, level: 0 }] };
        assert!(matches!(s.put_playlist("bad", pl), Err(StoreError::UnsupportedPattern(_))));
        let pl = Playlist { version: 1, name: "Good".into(), model: Model::Hush, mode: Mode::Loop, items: vec![Item { pat: "flutter".into(), dur: 30, level: 0 }] };
        s.put_playlist("good", pl).unwrap();
        assert!(matches!(s.delete(Kind::Patterns, "flutter"), Err(StoreError::InUse(_))));
        s.delete(Kind::Playlists, "good").unwrap();
        s.delete(Kind::Patterns, "flutter").unwrap();
        // a missing waveform is refused
        let p = Pattern { version: 1, name: "X".into(), toys: vec![Model::Edge], tracks: vec![Track { wf: "nope".into(), speed: 1.0, scale: 100.0 }] };
        assert!(matches!(s.put_pattern("x", p), Err(StoreError::Invalid(_))));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn rename_keeps_slug_and_hand_copied_files_are_found() {
        let (mut s, root) = fresh("rename");
        let mut w = s.get::<Waveform>(Kind::Waveforms, "steady").unwrap();
        w.name = "Even".into();
        s.put_waveform("steady", w).unwrap();
        assert!(s.list(Kind::Waveforms).contains(&Entry { name: "Even".into(), slug: "steady".into() }));
        fs::write(s.dir.library("waveforms").join("mine.json"), r#"{"name":"Mine","samples":[1,2,300]}"#).unwrap();
        s.reconcile();
        assert!(s.exists(Kind::Waveforms, "mine"));
        assert!(s.list(Kind::Waveforms).iter().any(|e| e.slug == "mine" && e.name == "Mine"));
        assert!(s.get::<Waveform>(Kind::Waveforms, "mine").is_ok());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn paths_cannot_escape() {
        let (s, root) = fresh("path");
        assert!(matches!(s.get_raw(Kind::Waveforms, "../preferences"), Err(StoreError::Invalid(_))));
        assert!(matches!(s.get_raw(Kind::Waveforms, "a/b"), Err(StoreError::Invalid(_))));
        let _ = fs::remove_dir_all(root);
    }
}
