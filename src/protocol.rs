//! Lovense commands and replies: ASCII text ending in `;`, written to one characteristic and answered on another.
//! See docs/protocol-research.md. Only what was tested on real toys is used here.

use crate::model::{LEVEL_MAX, Model};

/// Services the toys advertise: the older fixed ones, and every `...-4bd4-bbd5-a6920e4c5653` service (buttplug lists 39).
pub const SERVICE_SUFFIX: &str = "-4bd4-bbd5-a6920e4c5653";
pub const OLD_SERVICES: [&str; 2] = ["0000fff0-0000-1000-8000-00805f9b34fb", "6e400001-b5a3-f393-af3d-91e1d1dbd2d1"];
/// The Silicon Labs firmware-update service on the toys we tested. It is never written to.
pub const OTA_SERVICE: &str = "1d14d6ee-fd63-4fa1-bfa4-8f47b42119f0";

pub fn is_lovense_service(uuid: &str) -> bool {
    let u = uuid.to_ascii_lowercase();
    u != OTA_SERVICE && (u.ends_with(SERVICE_SUFFIX) || OLD_SERVICES.contains(&u.as_str()))
}

/// What a toy sent back.
#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    Ok,
    Err,
    Battery(u8),
    /// `<model code>:<firmware>:<address>;`, the code being one or two capital letters.
    DeviceType { code: String, firmware: String },
    /// Anything else, for example the Edge's echo of `Vibrate1:8;`.
    Other(String),
}

/// Parses one reply (with or without its closing `;`).
pub fn parse_reply(s: &str) -> Reply {
    let s = s.trim().trim_end_matches(';').trim();
    if s.eq_ignore_ascii_case("OK") {
        return Reply::Ok;
    }
    if s.eq_ignore_ascii_case("ERR") {
        return Reply::Err;
    }
    // while a motor runs, the battery reply carries an "s" (seen on the Mini Sex Machine: `s100;`)
    let level = s.strip_prefix('s').unwrap_or(s);
    if !level.is_empty() && level.len() <= 3 && level.bytes().all(|b| b.is_ascii_digit())
        && let Ok(n) = level.parse::<u16>() {
            return Reply::Battery(n.min(100) as u8);
        }
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() >= 3 {
        let code = parts[0];
        if (1..=2).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_uppercase()) && !parts[1].is_empty() && parts[1].bytes().all(|b| b.is_ascii_digit()) {
            return Reply::DeviceType { code: code.to_string(), firmware: parts[1].to_string() };
        }
    }
    Reply::Other(s.to_string())
}

pub const DEVICE_TYPE: &str = "DeviceType;";
pub const BATTERY: &str = "Battery;";

/// The command (or commands) that set a toy's levels. The Edge has two motors, set separately; the others take one number.
pub fn level_commands(model: Model, levels: &[u8]) -> Vec<String> {
    let l = |i: usize| levels.get(i).copied().unwrap_or(0).min(LEVEL_MAX);
    match model {
        Model::Edge => vec![format!("Vibrate1:{};", l(0)), format!("Vibrate2:{};", l(1))],
        Model::Hush | Model::Machine => vec![format!("Vibrate:{};", l(0))],
    }
}

/// The model, where the advertised service gives it away. Only the two seen on real toys are listed.
pub fn model_from_service(uuid: &str) -> Option<Model> {
    let u = uuid.to_ascii_lowercase();
    match u.get(..8)? {
        "50300001" => Some(Model::Edge),
        "5a300001" => Some(Model::Hush),
        // "FS", as the Mini Sex Machine advertises it
        "46530001" => Some(Model::Machine),
        _ => None,
    }
}

/// Stops everything at once: `Vibrate:0;` is the same on every model and, on the Edge, stops both motors.
pub const STOP: &str = "Vibrate:0;";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies() {
        assert_eq!(parse_reply("OK;"), Reply::Ok);
        assert_eq!(parse_reply("79;"), Reply::Battery(79));
        assert_eq!(parse_reply("s100;"), Reply::Battery(100), "while a motor runs");
        assert_eq!(parse_reply("s;"), Reply::Other("s".into()));
        assert_eq!(parse_reply("P:243:AA:BB:CC:DD:EE:FF;"), Reply::DeviceType { code: "P".into(), firmware: "243".into() });
        assert_eq!(parse_reply("Z:331:AABBCCDDEEFF;"), Reply::DeviceType { code: "Z".into(), firmware: "331".into() });
        assert_eq!(parse_reply("FS:12:AABBCCDDEEFF;"), Reply::DeviceType { code: "FS".into(), firmware: "12".into() });
        assert_eq!(parse_reply("Vibrate1:8;;"), Reply::Other("Vibrate1:8".into()));
        assert_eq!(parse_reply("ERR;"), Reply::Err);
    }

    #[test]
    fn commands() {
        assert_eq!(level_commands(Model::Edge, &[8, 20]), ["Vibrate1:8;", "Vibrate2:20;"]);
        assert_eq!(level_commands(Model::Edge, &[8]), ["Vibrate1:8;", "Vibrate2:0;"]);
        assert_eq!(level_commands(Model::Hush, &[99]), ["Vibrate:20;"]);
    }

    #[test]
    fn services() {
        assert!(is_lovense_service("50300001-0023-4bd4-bbd5-a6920e4c5653"));
        assert!(is_lovense_service("5A300001-0023-4BD4-BBD5-A6920E4C5653"));
        assert!(is_lovense_service("6e400001-b5a3-f393-af3d-91e1d1dbd2d1"));
        assert!(!is_lovense_service(OTA_SERVICE));
        assert_eq!(model_from_service("50300001-0023-4bd4-bbd5-a6920e4c5653"), Some(Model::Edge));
        assert_eq!(model_from_service("5A300001-0023-4bd4-bbd5-a6920e4c5653"), Some(Model::Hush));
        assert_eq!(model_from_service("46530001-0023-4bd4-bbd5-a6920e4c5653"), Some(Model::Machine));
        assert_eq!(model_from_service("6e400001-b5a3-f393-af3d-91e1d1dbd2d1"), None);
        assert!(!is_lovense_service("0000180f-0000-1000-8000-00805f9b34fb"));
    }
}
