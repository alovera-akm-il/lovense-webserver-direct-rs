//! Reading uploaded files into waveforms. The same rules as the mockup's: at most 1 MB and 30 minutes, values clamped, and a
//! file never chooses a name on disk (the caller makes the slug).

use serde_json::Value;

use crate::model::{HZ, LEVEL_MAX, MAX_WAVE_SECS, Model};

pub const MAX_UPLOAD: usize = 1_000_000;

#[derive(Debug, PartialEq)]
pub enum UploadError {
    TooLarge,
    Unsupported(String),
    Invalid(String),
}

impl std::fmt::Display for UploadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UploadError::TooLarge => write!(f, "larger than 1 MB"),
            UploadError::Unsupported(s) | UploadError::Invalid(s) => f.write_str(s),
        }
    }
}

/// What a file held: one or two curves (one for each motor), and for a pattern file the toy types it listed.
#[derive(Debug)]
pub struct Parsed {
    pub name: String,
    pub curves: Vec<Vec<u8>>,
    /// Never contains the machine: a file cannot enable it.
    pub toys: Option<Vec<Model>>,
}

/// `format` is `csv`, `funscript`, `json` or `txt`. `fallback_name` is used when the file has no name of its own.
pub fn parse(format: &str, fallback_name: &str, body: &[u8]) -> Result<Parsed, UploadError> {
    if body.len() > MAX_UPLOAD {
        return Err(UploadError::TooLarge);
    }
    let text = std::str::from_utf8(body).map_err(|_| UploadError::Invalid("not text (it must be UTF-8)".into()))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    match format.to_ascii_lowercase().as_str() {
        "csv" => Ok(Parsed { name: fallback_name.into(), curves: parse_csv(text)?, toys: None }),
        "txt" => {
            let digits = strip_pattern_labels(text);
            if digits.is_empty() {
                return Err(UploadError::Invalid("no digits found".into()));
            }
            let pts: Vec<(f64, f64)> = digits.chars().enumerate().map(|(i, c)| (i as f64 / 2.0, c.to_digit(10).unwrap_or(0) as f64 / 9.0 * 100.0)).collect();
            Ok(Parsed { name: fallback_name.into(), curves: vec![resample(pts, false)?], toys: None })
        }
        "funscript" | "json" => {
            let j: Value = serde_json::from_str(text).map_err(|e| UploadError::Invalid(format!("not valid JSON: {e}")))?;
            if let Some(actions) = j.get("actions").and_then(Value::as_array) {
                let pts = actions.iter().filter_map(|a| Some((a.get("at")?.as_f64()? / 1000.0, a.get("pos")?.as_f64()?))).collect();
                return Ok(Parsed { name: fallback_name.into(), curves: vec![resample(pts, true)?], toys: None });
            }
            let name = j.get("name").and_then(Value::as_str).filter(|s| !s.trim().is_empty()).unwrap_or(fallback_name).to_string();
            if let Some(s) = j.get("samples") {
                return Ok(Parsed { name, curves: vec![clean(s)?], toys: None });
            }
            if let Some(tracks) = j.get("tracks").and_then(Value::as_array) {
                let curves = tracks.iter().take(2).map(|t| clean(t.get("samples").unwrap_or(&Value::Null))).collect::<Result<Vec<_>, _>>()?;
                if curves.is_empty() {
                    return Err(UploadError::Invalid("a pattern file needs at least one track with samples".into()));
                }
                let toys = j.get("toys").and_then(Value::as_array).map(|a| {
                    a.iter().filter_map(|v| serde_json::from_value::<Model>(v.clone()).ok()).filter(|m| *m != Model::Machine).collect::<Vec<_>>()
                });
                return Ok(Parsed { name, curves, toys });
            }
            Err(UploadError::Invalid("not a waveform or pattern file".into()))
        }
        other => Err(UploadError::Unsupported(format!("'{other}' files are not read (csv, funscript, json and txt are)"))),
    }
}

fn clean(v: &Value) -> Result<Vec<u8>, UploadError> {
    let a = v.as_array().filter(|a| !a.is_empty() && a.len() <= MAX_WAVE_SECS * HZ as usize).ok_or_else(|| UploadError::Invalid("bad or missing samples (1 to 18000 numbers)".into()))?;
    Ok(a.iter().map(|x| x.as_f64().filter(|f| f.is_finite()).unwrap_or(0.0).round().clamp(0.0, 100.0) as u8).collect())
}

/// Removes Lovense's own pattern labels (`P1:20/5:`) and keeps digits only.
fn strip_pattern_labels(text: &str) -> String {
    let b: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == 'P' {
            // P<digits>:  optionally followed by <digits>/<digits>:
            let mut j = i + 1;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            if j < b.len() && b[j] == ':' {
                j += 1;
                let mut k = j;
                while k < b.len() && b[k].is_ascii_digit() {
                    k += 1;
                }
                if k > j && k < b.len() && b[k] == '/' {
                    let mut m = k + 1;
                    while m < b.len() && b[m].is_ascii_digit() {
                        m += 1;
                    }
                    if m > k + 1 && m < b.len() && b[m] == ':' {
                        j = m + 1;
                    }
                }
                i = j;
                continue;
            }
        }
        if b[i].is_ascii_digit() {
            out.push(b[i]);
        }
        i += 1;
    }
    out
}

/// Samples points (seconds, 0..=100) at 10 a second: held until the next point, or joined by straight lines.
fn resample(mut pts: Vec<(f64, f64)>, linear: bool) -> Result<Vec<u8>, UploadError> {
    pts.retain(|p| p.0.is_finite() && p.1.is_finite() && p.0 >= 0.0);
    pts.sort_by(|a, b| a.0.total_cmp(&b.0));
    if pts.is_empty() {
        return Err(UploadError::Invalid("no usable rows".into()));
    }
    let t0 = pts[0].0;
    let last = pts[pts.len() - 1].0;
    let gap = if pts.len() > 1 { (last - t0) / (pts.len() - 1) as f64 } else { 1.0 };
    let secs = last - t0 + if linear { 1.0 / HZ } else if gap > 0.0 { gap } else { 1.0 };
    if secs > MAX_WAVE_SECS as f64 {
        return Err(UploadError::Invalid("longer than 30 minutes".into()));
    }
    let n = ((secs * HZ).round() as usize).max(HZ as usize);
    let mut j = 0;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let t = t0 + i as f64 / HZ;
        while j + 1 < pts.len() && pts[j + 1].0 <= t + 1e-9 {
            j += 1;
        }
        let a = pts[j];
        let v = match pts.get(j + 1) {
            Some(b) if linear && b.0 > a.0 => a.1 + (b.1 - a.1) * ((t - a.0) / (b.0 - a.0)).clamp(0.0, 1.0),
            _ => a.1,
        };
        out.push(v.round().clamp(0.0, 100.0) as u8);
    }
    Ok(out)
}

fn parse_csv(text: &str) -> Result<Vec<Vec<u8>>, UploadError> {
    let mut rows: Vec<Vec<String>> = text.lines().filter(|l| !l.trim().is_empty()).map(|l| l.split([',', ';', '\t']).map(|s| s.trim().to_string()).collect()).collect();
    if rows.is_empty() {
        return Err(UploadError::Invalid("the file is empty".into()));
    }
    let is_num = |s: &str| s.parse::<f64>().is_ok();
    let head: Option<Vec<String>> = if rows[0].iter().any(|c| !c.is_empty() && !is_num(c)) { Some(rows.remove(0).into_iter().map(|s| s.to_lowercase()).collect()) } else { None };
    if rows.is_empty() {
        return Err(UploadError::Invalid("no data rows".into()));
    }
    let mut t_col = 0;
    let mut v_cols: Vec<usize> = (1..rows[0].len()).collect();
    if let Some(h) = &head {
        t_col = ["second", "seconds", "time_s", "t", "time"].iter().find_map(|n| h.iter().position(|c| c == n)).unwrap_or(0);
        let named: Vec<usize> = h.iter().enumerate().filter(|(_, n)| is_level_name(n)).map(|(i, _)| i).collect();
        v_cols = if named.is_empty() { (0..h.len()).filter(|&i| i != t_col).collect() } else { named };
    }
    v_cols.truncate(2);
    if v_cols.is_empty() {
        return Err(UploadError::Invalid("needs a time column and a level column".into()));
    }
    let num = |r: &Vec<String>, i: usize| r.get(i).and_then(|s| s.parse::<f64>().ok());
    let peak = rows.iter().flat_map(|r| v_cols.iter().map(|&i| num(r, i).unwrap_or(0.0))).fold(0.0_f64, f64::max);
    // values up to 20 are toy levels, anything above is percent
    let scale = if peak <= LEVEL_MAX as f64 { 100.0 / LEVEL_MAX as f64 } else { 1.0 };
    v_cols
        .iter()
        .map(|&c| {
            let pts = rows.iter().filter_map(|r| Some((num(r, t_col)?, num(r, c)? * scale))).collect();
            resample(pts, false)
        })
        .collect()
}

fn is_level_name(n: &str) -> bool {
    let n = n.trim();
    if matches!(n, "level" | "amplitude" | "amp" | "value") {
        return true;
    }
    for p in ["motor", "vibrate"] {
        if let Some(rest) = n.strip_prefix(p) {
            let rest = rest.trim();
            if rest.is_empty() || rest.chars().all(|c| c.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_with_levels_and_two_motors() {
        let p = parse("csv", "swell", b"time,motor1,motor2\n0,0,20\n1,10,0\n2,20,20\n").unwrap();
        assert_eq!(p.curves.len(), 2);
        assert_eq!(p.curves[0].len(), 30); // 3 rows one second apart: 3 s at 10 a second
        assert_eq!(p.curves[0][0], 0);
        assert_eq!(p.curves[0][10], 50); // level 10 of 20 is 50 %
        assert_eq!(p.curves[0][20], 100);
        assert_eq!(p.curves[1][0], 100);
    }

    #[test]
    fn csv_in_our_log_format_uses_the_level_column() {
        let p = parse("csv", "hush", b"time,second,level,rssi_dbm\n22:30:44,1,3,-77\n22:30:45,2,3,-75\n22:30:46,3,8,-76\n").unwrap();
        assert_eq!(p.curves.len(), 1);
        assert_eq!(p.curves[0][0], 15); // 3 of 20
        assert_eq!(p.curves[0][20], 40);
    }

    #[test]
    fn percent_values_are_kept() {
        let p = parse("csv", "x", b"t,level\n0,50\n1,100\n").unwrap();
        assert_eq!(p.curves[0][0], 50);
    }

    #[test]
    fn funscript_is_interpolated() {
        let p = parse("funscript", "fs", br#"{"actions":[{"at":0,"pos":0},{"at":1000,"pos":100}]}"#).unwrap();
        assert_eq!(p.curves[0].len(), 11);
        assert_eq!(p.curves[0][5], 50);
        assert_eq!(p.curves[0][10], 100);
    }

    #[test]
    fn digits_one_per_half_second() {
        let p = parse("txt", "d", b"P1:20/5:0;9;4;9").unwrap();
        // the label is dropped, the digits 0 9 4 9 remain... 'P1:20/5:' is a label; the rest is read
        assert_eq!(p.curves[0][0], 0);
        assert_eq!(p.curves[0][5], 100);
        assert_eq!(p.curves[0][10], 44);
        assert!(parse("txt", "d", b"nothing here").is_err());
    }

    #[test]
    fn json_waveform_and_pattern_clamp_and_drop_the_machine() {
        let w = parse("json", "x", br#"{"name":"Mine","samples":[0,50,150,-5]}"#).unwrap();
        assert_eq!((w.name.as_str(), w.curves[0].clone()), ("Mine", vec![0, 50, 100, 0]));
        let p = parse("json", "x", br#"{"name":"P","toys":["machine","edge"],"tracks":[{"samples":[1,2]},{"samples":[3]},{"samples":[9]}]}"#).unwrap();
        assert_eq!(p.curves.len(), 2);
        assert_eq!(p.toys, Some(vec![Model::Edge]));
        let p = parse("json", "x", br#"{"name":"P","toys":["machine"],"tracks":[{"samples":[1]}]}"#).unwrap();
        assert_eq!(p.toys, Some(vec![]));
    }

    #[test]
    fn bad_files_are_refused() {
        assert_eq!(parse("csv", "x", &vec![b'a'; MAX_UPLOAD + 1]).unwrap_err(), UploadError::TooLarge);
        assert!(matches!(parse("mp3", "x", b"a"), Err(UploadError::Unsupported(_))));
        assert!(matches!(parse("json", "x", b"{nope"), Err(UploadError::Invalid(_))));
        assert!(matches!(parse("json", "x", br#"{"tracks":[{"wf":"a"}]}"#), Err(UploadError::Invalid(_))));
        assert!(matches!(parse("csv", "x", &[0xff, 0xfe]), Err(UploadError::Invalid(_))));
        // longer than 30 minutes
        assert!(matches!(parse("csv", "x", b"t,level\n0,5\n4000,5\n"), Err(UploadError::Invalid(_))));
        assert!(matches!(parse("csv", "x", b"just words\nand more\n"), Err(UploadError::Invalid(_))));
    }
}
