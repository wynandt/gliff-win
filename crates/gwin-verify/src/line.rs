//! The output contract: one JSON object per line on stdout,
//! `{"check": .., "ok": bool, ..metrics}`.

use serde_json::Map;
use serde_json::Value;

/// One result line. `check` and `ok` always come first.
#[derive(Debug, Clone)]
pub struct Line {
    pub check: &'static str,
    pub ok: bool,
    pub metrics: Map<String, Value>,
}

impl Line {
    pub fn new(check: &'static str, ok: bool) -> Self {
        Self {
            check,
            ok,
            metrics: Map::new(),
        }
    }

    /// Adds one metric; later keys keep their insertion order.
    pub fn with(mut self, key: &str, value: impl Into<Value>) -> Self {
        self.metrics.insert(key.to_owned(), value.into());
        self
    }

    pub fn to_json(&self) -> String {
        let mut object = Map::new();
        object.insert("check".into(), Value::from(self.check));
        object.insert("ok".into(), Value::from(self.ok));
        for (key, value) in &self.metrics {
            object.insert(key.clone(), value.clone());
        }
        Value::Object(object).to_string()
    }
}

/// A float rounded to 0.01 for stable, readable output and comparisons.
pub fn round2_f64(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// A float rounded to 0.01 as a JSON number.
pub fn round2(x: f64) -> Value {
    Value::from(round2_f64(x))
}

/// Nearest-rank quantile of `samples` (the smallest value with at least `q` of
/// the samples at or below it); 0 when empty.
pub fn quantile(samples: &[f64], q: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    let rank = (q.clamp(0.0, 1.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::Line;
    use super::quantile;

    #[test]
    fn check_and_ok_come_first_then_insertion_order() {
        let line = Line::new("decode", false)
            .with("size", "1920x1080")
            .with("a", 1);
        assert_eq!(
            line.to_json(),
            r#"{"check":"decode","ok":false,"size":"1920x1080","a":1}"#
        );
    }

    #[test]
    fn quantile_is_nearest_rank() {
        let samples = [5.0, 1.0, 4.0, 2.0, 3.0];
        assert_eq!(quantile(&samples, 0.5), 3.0);
        assert_eq!(quantile(&samples, 0.95), 5.0);
        assert_eq!(quantile(&samples, 0.0), 1.0);
        assert_eq!(quantile(&[], 0.95), 0.0);

        let rev: Vec<f64> = (1..=100).rev().map(f64::from).collect();
        assert_eq!(quantile(&rev, 0.5), 50.0, "p50");
        assert_eq!(quantile(&rev, 0.95), 95.0, "p95");
        assert_eq!(quantile(&rev, 1.0), 100.0, "max");
    }

    #[test]
    fn shared_helpers_have_one_definition() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .expect("repository root from the gwin-verify manifest");
        let rules: &[(&str, &[&str], &str)] = &[
            (
                "fn clean_mode(",
                &["crates/gliff-windows/src", "crates/gwin-verify/src"],
                "crates/gliff-windows/src/layout.rs",
            ),
            (
                "fn quantile(",
                &["crates/gwin-verify/src"],
                "crates/gwin-verify/src/line.rs",
            ),
            (
                "fn round2(",
                &["crates/gwin-verify/src"],
                "crates/gwin-verify/src/line.rs",
            ),
        ];
        let mut copies = Vec::new();
        for (needle, roots, owner) in rules {
            for rel in *roots {
                collect(&root.join(rel), &root, needle, owner, &mut copies);
            }
        }
        assert!(
            copies.is_empty(),
            "duplicate helper definitions remain: {copies:?}"
        );
    }

    fn collect(dir: &Path, root: &Path, needle: &str, owner: &str, copies: &mut Vec<String>) {
        let entries = fs::read_dir(dir).expect("read directory");
        for entry in entries {
            let path = entry.expect("directory entry").path();
            if path.is_dir() {
                collect(&path, root, needle, owner, copies);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let shown = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if shown == owner || shown == "crates/gwin-verify/src/line.rs" {
                continue;
            }
            let text = fs::read_to_string(&path).expect("read source file");
            if text.contains(needle) {
                copies.push(format!("{shown} ({needle})"));
            }
        }
    }
}
