//! The things the program is about: toy types, waveforms, patterns, playlists. These are also the saved file formats.

use serde::{Deserialize, Serialize};

/// Samples per second in a waveform.
pub const HZ: f64 = 10.0;
/// The toy's own level range.
pub const LEVEL_MAX: u8 = 20;
/// Longest uploaded or saved waveform, in seconds.
pub const MAX_WAVE_SECS: usize = 1800;
/// Longest single playlist item, and longest session, in seconds (8 hours).
pub const MAX_ITEM_SECS: u32 = 8 * 3600;
/// Most items in one playlist.
pub const MAX_ITEMS: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Model {
    Edge,
    Hush,
    Machine,
}

impl Model {
    pub fn label(self) -> &'static str {
        match self {
            Model::Edge => "Edge 2",
            Model::Hush => "Hush 2",
            Model::Machine => "Mini Sex Machine",
        }
    }
    /// Number of outputs ("motors") the toy has.
    pub fn motors(self) -> usize {
        if self == Model::Edge { 2 } else { 1 }
    }
    pub fn motor_names(self) -> &'static [&'static str] {
        match self {
            Model::Edge => &["Top motor", "Second motor"],
            Model::Hush => &["Motor"],
            Model::Machine => &["Thrust speed"],
        }
    }
    /// The highest level a new toy of this type is allowed.
    pub fn default_max(self) -> u8 {
        if self == Model::Machine { 8 } else { LEVEL_MAX }
    }
    /// The most levels per second the output may change by while playing, if limited. A stop is never limited.
    pub fn ramp(self) -> Option<f32> {
        (self == Model::Machine).then_some(2.0)
    }
    /// The type for the model code in a `DeviceType;` reply. `FS` is the Mini Sex Machine (docs/mini-sex-machine.md).
    pub fn from_code(c: &str) -> Option<Model> {
        match c {
            "P" => Some(Model::Edge),
            "Z" => Some(Model::Hush),
            "FS" => Some(Model::Machine),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Waveform {
    #[serde(default = "one")]
    pub version: u32,
    pub name: String,
    /// 0..=100, ten a second. Out-of-range or fractional values in a file are clamped and rounded on load.
    #[serde(deserialize_with = "lenient_samples")]
    pub samples: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Track {
    /// Slug of a waveform.
    pub wf: String,
    #[serde(default = "one_f")]
    pub speed: f32,
    #[serde(default = "hundred")]
    pub scale: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Pattern {
    #[serde(default = "one")]
    pub version: u32,
    pub name: String,
    pub toys: Vec<Model>,
    pub tracks: Vec<Track>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Once,
    #[default]
    Loop,
    Shuffle,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Item {
    /// Slug of a pattern.
    pub pat: String,
    /// Seconds.
    pub dur: u32,
    /// Added to the base level.
    #[serde(default)]
    pub level: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Playlist {
    #[serde(default = "one")]
    pub version: u32,
    pub name: String,
    pub model: Model,
    #[serde(default)]
    pub mode: Mode,
    pub items: Vec<Item>,
}

/// One toy's part of a saved session.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionToy {
    pub toy: String,
    pub base: Vec<u8>,
    /// Where the toy was being used; absent if the session was saved without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<String>,
    #[serde(default)]
    pub mode: Mode,
    #[serde(default)]
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionFile {
    #[serde(default = "one")]
    pub version: u32,
    pub name: String,
    /// Seconds; 0 means until stopped.
    pub length: u32,
    /// The Defer and Cooldown settings; absent in a session saved before there were any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holds: Option<crate::hold::HoldSettings>,
    pub toys: Vec<SessionToy>,
}

fn lenient_samples<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
    let v = Vec::<f64>::deserialize(d)?;
    Ok(v.into_iter().map(|x| if x.is_finite() { x.round().clamp(0.0, 100.0) as u8 } else { 0 }).collect())
}

fn one() -> u32 {
    1
}
fn one_f() -> f32 {
    1.0
}
fn hundred() -> f32 {
    100.0
}

impl Waveform {
    pub fn clamp(&mut self) {
        self.samples.truncate(MAX_WAVE_SECS * HZ as usize);
        for s in &mut self.samples {
            *s = (*s).min(100);
        }
    }
}

impl Pattern {
    pub fn clamp(&mut self) {
        self.tracks.truncate(2);
        for t in &mut self.tracks {
            t.speed = if t.speed.is_finite() { t.speed.clamp(0.1, 10.0) } else { 1.0 };
            t.scale = if t.scale.is_finite() { t.scale.clamp(0.0, 100.0) } else { 100.0 };
        }
        self.toys.dedup();
    }
}

pub fn clamp_items(items: &mut Vec<Item>) {
    items.truncate(MAX_ITEMS);
    for i in items {
        i.dur = i.dur.clamp(1, MAX_ITEM_SECS);
        i.level = i.level.clamp(-(LEVEL_MAX as i32), LEVEL_MAX as i32);
    }
}

/// A name's slug: lower case letters and digits, one dash between runs. The slug is a saved thing's permanent id.
pub fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            if dash && !out.is_empty() {
                out.push('-');
            }
            dash = false;
            out.push(c.to_ascii_lowercase());
        } else {
            dash = true;
        }
    }
    if out.is_empty() { "untitled".into() } else { out.chars().take(60).collect() }
}

/// Whether a string can be used as a slug in a path: nothing but lower case letters, digits and single dashes.
pub fn valid_slug(s: &str) -> bool {
    !s.is_empty() && s.len() <= 60 && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') && !s.starts_with('-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        assert_eq!(slugify("Slow Build!"), "slow-build");
        assert_eq!(slugify("  ../etc/passwd "), "etc-passwd");
        assert_eq!(slugify("***"), "untitled");
        assert!(valid_slug("slow-build"));
        assert!(!valid_slug("../x"));
        assert!(!valid_slug("A"));
    }

    #[test]
    fn model_codes() {
        assert_eq!(Model::from_code("P"), Some(Model::Edge));
        assert_eq!(Model::from_code("Z"), Some(Model::Hush));
        assert_eq!(Model::from_code("FS"), Some(Model::Machine));
        assert_eq!(Model::from_code("Q"), None);
    }
}
