//! The same `%AppData%\GHelper\config.json` the C# app uses; unknown keys are preserved.
use serde_json::{Map, Value};
use std::path::PathBuf;

#[derive(Default)]
pub struct Config {
    map: Map<String, Value>,
    path: Option<PathBuf>,
}

impl Config {
    pub fn load() -> Self {
        let path = crate::util::data_dir().join("config.json");
        let map = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| parse(&s))
            .or_else(|| std::fs::read_to_string(path.with_extension("json.bak")).ok().and_then(|s| parse(&s)));
        // A file that exists but cannot be parsed is left alone rather than overwritten.
        let writable = map.is_some() || !path.exists();
        Config { map: map.unwrap_or_default(), path: writable.then_some(path) }
    }

    pub fn get(&self, key: &str) -> Option<i64> {
        match self.map.get(key)? {
            Value::Number(n) => n.as_i64(),
            Value::Bool(b) => Some(*b as i64),
            Value::String(s) => s.parse().ok(),
            _ => None,
        }
    }

    pub fn int(&self, key: &str, default: i64) -> i64 {
        self.get(key).unwrap_or(default)
    }

    pub fn is(&self, key: &str) -> bool {
        self.get(key) == Some(1)
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        self.map.get(key)?.as_str()
    }

    pub fn set(&mut self, key: &str, value: impl Into<Value>) {
        let value = value.into();
        if self.map.get(key) == Some(&value) {
            return;
        }
        self.map.insert(key.to_string(), value);
        self.save();
    }

    fn save(&self) {
        let (Some(path), false) = (&self.path, crate::util::dry()) else { return };
        let Ok(json) = serde_json::to_string_pretty(&self.map) else { return };
        let tmp = path.with_extension("json.tmp");
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if std::fs::write(&tmp, json).is_ok() {
            if let Err(e) = std::fs::rename(&tmp, path) {
                crate::util::log(format!("config save failed: {e}"));
            }
        }
    }
}

fn parse(s: &str) -> Option<Map<String, Value>> {
    serde_json::from_str(s.trim_start_matches('\u{feff}')).ok()
}

/// Fan curve: 8 temperatures followed by 8 percentages, stored as "1E-31-...".
pub type Curve = [u8; 16];

pub fn parse_curve(s: &str) -> Option<Curve> {
    let bytes: Vec<u8> = s.split('-').map(|h| u8::from_str_radix(h, 16)).collect::<Result<_, _>>().ok()?;
    let curve: Curve = bytes.try_into().ok()?;
    valid_curve(&curve).then_some(curve)
}

pub fn format_curve(c: &Curve) -> String {
    c.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join("-")
}

/// Temperatures must rise, speeds stay within 0..=100.
pub fn valid_curve(c: &Curve) -> bool {
    c[..8].windows(2).all(|w| w[0] <= w[1]) && c[0] > 0 && c[7] <= 110 && c[8..].iter().all(|&p| p <= 100)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curve_round_trip() {
        let text = "1E-31-3C-42-4A-57-63-6D-00-15-15-15-22-23-2B-3F";
        let c = parse_curve(text).unwrap();
        assert_eq!(format_curve(&c), text);
    }

    #[test]
    fn bad_curves_rejected() {
        assert!(parse_curve("00-00-00-00-00-00-00-00-00-00-00-00-00-00-00-00").is_none());
        assert!(parse_curve("1E-31").is_none());
        assert!(parse_curve("zz").is_none());
    }

    #[test]
    fn unknown_keys_survive() {
        let mut c = Config { map: parse("{\"mystery\":\"x\",\"charge_limit\":80}").unwrap(), path: None };
        c.set("charge_limit", 60);
        assert_eq!(c.text("mystery"), Some("x"));
        assert_eq!(c.get("charge_limit"), Some(60));
    }
}
