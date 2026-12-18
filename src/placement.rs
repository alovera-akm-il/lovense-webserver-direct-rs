//! Placements: where a toy is being used, each with the highest level a toy there is ever given. They are kept in
//! `placements.json` as `{"version": 1, "placements": {"name": limit}}`, limits in levels (0 to 20).

use std::{collections::BTreeMap, fs, path::Path};

use serde::{Deserialize, Serialize};

use crate::{config::atomic_write, model::LEVEL_MAX};

pub type Placements = BTreeMap<String, u8>;

/// Longest name a placement may have.
pub const NAME_MAX: usize = 40;

#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    placements: Placements,
}

pub fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.trim() == name && name.chars().count() <= NAME_MAX && !name.chars().any(char::is_control)
}

/// Reads the file. A missing file is no placements; one that cannot be read is an error, and is left as it is.
pub fn load(path: &Path) -> Result<Placements, String> {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Placements::new()),
        Err(e) => return Err(e.to_string()),
    };
    let mut f: File = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    f.placements.values_mut().for_each(|v| *v = (*v).min(LEVEL_MAX));
    Ok(f.placements)
}

pub fn save(path: &Path, placements: &Placements) -> std::io::Result<()> {
    let mut b = serde_json::to_vec_pretty(&File { version: 1, placements: placements.clone() })?;
    b.push(b'\n');
    atomic_write(path, &b)
}
