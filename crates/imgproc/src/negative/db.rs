//! Separate film-profile database (`research/negative-conversion.md` §3.1, §4.1–§4.2).
//!
//! Stores user-calibrated or open-format film stock profiles outside the application binary,
//! keyed by `(source, vendor, brand, film_type)`, with scanner-source aliasing (e.g.
//! `"EpsonV800"` → `"EpsonV700"` for the GT-X980) and fallback to the built-in 2-point
//! `(Linear)` profile.
//!
//! Film profiles from other software are never copied or bundled.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::Path;

use super::{Curve, Profile};

const MAGIC: &str = "FILMDB 1";

/// Database key `(source, vendor, brand, film_type)`.
pub type ProfileKey = (String, String, String, String);

/// Errors returned by [`FilmProfileDb`] I/O and mutations.
#[derive(Debug)]
pub enum DbError {
    Io(io::Error),
    Parse { line: usize, message: String },
    AlreadyExists(ProfileKey),
}

impl std::fmt::Display for DbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DbError::Io(e) => write!(f, "film profile database I/O: {e}"),
            DbError::Parse { line, message } => {
                write!(
                    f,
                    "film profile database parse error on line {line}: {message}"
                )
            }
            DbError::AlreadyExists((s, v, b, t)) => {
                write!(f, "film profile already exists: {s} / {v} / {b} / {t}")
            }
        }
    }
}

impl std::error::Error for DbError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            DbError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for DbError {
    fn from(e: io::Error) -> Self {
        DbError::Io(e)
    }
}

/// Separate in-memory / on-disk catalogue of film stock profiles (negative spec §4.1–§4.2).
#[derive(Debug, Clone)]
pub struct FilmProfileDb {
    profiles: BTreeMap<ProfileKey, Profile>,
    /// Scanner-source alias map (e.g. `"EpsonV800"` → `"EpsonV700"`, negative spec §4.1).
    source_aliases: BTreeMap<String, String>,
    default_source: String,
}

impl Default for FilmProfileDb {
    fn default() -> Self {
        Self::new()
    }
}

impl FilmProfileDb {
    /// Create a database pre-populated only with standard scanner-source aliases
    /// (`"EpsonV800"` → `"EpsonV700"` for the GT-X980) and the minimal generic fallback
    /// profiles (`Standard`, `Monochrome`, `Linear`). Film stocks are loaded externally
    /// from `profiles.filmdb` via [`Self::load_file`].
    pub fn new() -> Self {
        let mut source_aliases = BTreeMap::new();
        source_aliases.insert("EpsonV800".to_string(), "EpsonV700".to_string());
        let mut db = Self {
            profiles: BTreeMap::new(),
            source_aliases,
            default_source: "EpsonV700".to_string(),
        };
        db.upsert(Profile::standard());
        db.upsert(Profile::monochrome());
        db.upsert(Profile::linear());
        db
    }

    /// Merge another database into `self`, overwriting entries with matching keys.
    pub fn merge(&mut self, other: FilmProfileDb) {
        for (a, t) in other.source_aliases {
            self.source_aliases.insert(a, t);
        }
        for (k, p) in other.profiles {
            self.profiles.insert(k, p);
        }
    }

    /// Resolve a scanner source name through the alias table (negative spec §4.1).
    pub fn resolve_source<'a>(&'a self, source: &'a str) -> &'a str {
        self.source_aliases
            .get(source)
            .map(String::as_str)
            .unwrap_or(source)
    }

    /// Register or override a scanner-source alias (e.g. `alias` → `target`).
    pub fn add_source_alias(&mut self, alias: impl Into<String>, target: impl Into<String>) {
        self.source_aliases.insert(alias.into(), target.into());
    }

    /// Number of profiles stored in the database (including the built-in `(Linear)` profile).
    pub fn len(&self) -> usize {
        self.profiles.len()
    }

    /// True if no profiles are stored.
    pub fn is_empty(&self) -> bool {
        self.profiles.is_empty()
    }

    /// Insert or replace a profile in the database.
    pub fn upsert(&mut self, profile: Profile) {
        self.profiles.insert(profile.key(), profile);
    }

    /// Remove a profile by its exact `(source, vendor, brand, film_type)` key.
    pub fn remove(&mut self, key: &ProfileKey) -> Option<Profile> {
        self.profiles.remove(key)
    }

    /// True if a profile with this exact key is stored.
    pub fn contains_key(&self, key: &ProfileKey) -> bool {
        self.profiles.contains_key(key)
    }

    /// Insert a user-created custom profile, refusing to overwrite an existing entry with
    /// the same `(source, vendor, brand, film_type)` key (negative spec §4.1).
    pub fn insert_custom(&mut self, profile: Profile) -> Result<(), DbError> {
        let key = profile.key();
        if self.profiles.contains_key(&key) {
            return Err(DbError::AlreadyExists(key));
        }
        self.profiles.insert(key, profile);
        Ok(())
    }

    /// Exact lookup after resolving `source` through the alias table.
    pub fn get(
        &self,
        source: &str,
        vendor: &str,
        brand: &str,
        film_type: &str,
    ) -> Option<&Profile> {
        let resolved = self.resolve_source(source);
        let key = (
            resolved.to_string(),
            vendor.to_string(),
            brand.to_string(),
            film_type.to_string(),
        );
        self.profiles.get(&key)
    }

    /// Look up a profile with the fallback chain (negative spec §4.1):
    /// 1. Exact `(resolved_source, vendor, brand, film_type)`,
    /// 2. First profile under `resolved_source`,
    /// 3. First profile under `default_source`,
    /// 4. Built-in `(Linear)` profile.
    pub fn get_or_default(
        &self,
        source: &str,
        vendor: &str,
        brand: &str,
        film_type: &str,
    ) -> Profile {
        if let Some(p) = self.get(source, vendor, brand, film_type) {
            return p.clone();
        }
        let resolved = self.resolve_source(source);
        if let Some((_, p)) = self.profiles.iter().find(|((s, _, _, _), _)| s == resolved) {
            return p.clone();
        }
        if let Some((_, p)) = self
            .profiles
            .iter()
            .find(|((s, _, _, _), _)| s == &self.default_source)
        {
            return p.clone();
        }
        Profile::linear()
    }

    /// Sorted list of distinct scanner sources present in the database.
    pub fn sources(&self) -> Vec<&str> {
        let set: BTreeSet<&str> = self
            .profiles
            .keys()
            .map(|(s, _, _, _)| s.as_str())
            .collect();
        set.into_iter().collect()
    }

    /// Sorted list of profiles matching a source (after alias resolution).
    pub fn profiles_for_source(&self, source: &str) -> Vec<&Profile> {
        let resolved = self.resolve_source(source);
        self.profiles
            .iter()
            .filter(|((s, _, _, _), _)| s == resolved)
            .map(|(_, p)| p)
            .collect()
    }

    /// Distinct vendors for `source` (with `"Other"` first if present, then alphabetical).
    pub fn vendors(&self, source: &str) -> Vec<&str> {
        let resolved = self.resolve_source(source);
        let set: BTreeSet<&str> = self
            .profiles
            .keys()
            .filter(|(s, _, _, _)| s == resolved)
            .map(|(_, v, _, _)| v.as_str())
            .collect();
        let mut out: Vec<&str> = Vec::with_capacity(set.len());
        if set.contains("Other") {
            out.push("Other");
        }
        for v in set {
            if v != "Other" {
                out.push(v);
            }
        }
        out
    }

    /// Distinct brands/types for `(source, vendor)` (`"Other"` first if present).
    pub fn brands(&self, source: &str, vendor: &str) -> Vec<&str> {
        let resolved = self.resolve_source(source);
        let set: BTreeSet<&str> = self
            .profiles
            .keys()
            .filter(|(s, v, _, _)| s == resolved && v == vendor)
            .map(|(_, _, b, _)| b.as_str())
            .collect();
        let mut out: Vec<&str> = Vec::with_capacity(set.len());
        if set.contains("Other") {
            out.push("Other");
        }
        for b in set {
            if b != "Other" {
                out.push(b);
            }
        }
        out
    }

    /// Distinct ISO/film_type entries for `(source, vendor, brand)` (`<Standard>`,
    /// `<Monochrome>`, `<Linear>` ordered first if present).
    pub fn film_types(&self, source: &str, vendor: &str, brand: &str) -> Vec<&str> {
        let resolved = self.resolve_source(source);
        let set: BTreeSet<&str> = self
            .profiles
            .keys()
            .filter(|(s, v, b, _)| s == resolved && v == vendor && b == brand)
            .map(|(_, _, _, t)| t.as_str())
            .collect();
        let mut out: Vec<&str> = Vec::with_capacity(set.len());
        for pref in ["<Standard>", "<Monochrome>", "<Linear>"] {
            if set.contains(pref) {
                out.push(pref);
            }
        }
        for t in set {
            if !matches!(t, "<Standard>" | "<Monochrome>" | "<Linear>") {
                out.push(t);
            }
        }
        out
    }

    /// Serialise the database to the open line-oriented `FILMDB 1` text format.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "{MAGIC}");
        for (alias, target) in &self.source_aliases {
            let _ = writeln!(out, "ALIAS\t{alias}\t{target}");
        }
        for p in self.profiles.values() {
            let mono = if p.is_monochrome { "\tmono" } else { "" };
            let _ = writeln!(
                out,
                "PROFILE\t{}\t{}\t{}\t{}\t{}{mono}",
                escape_field(&p.source),
                escape_field(&p.vendor),
                escape_field(&p.brand),
                escape_field(&p.film_type),
                escape_field(&p.name),
            );
            if let Some([r, g, b]) = p.spans {
                let _ = writeln!(out, "SPAN\t{r}\t{g}\t{b}");
            }
            for curve in &p.curves {
                let n = curve.channels[0].len();
                let _ = writeln!(out, "CURVE\t{n}");
                for i in 0..n {
                    let (rx, ry) = curve.channels[0][i];
                    let (gx, gy) = curve.channels[1].get(i).copied().unwrap_or((rx, ry));
                    let (bx, by) = curve.channels[2].get(i).copied().unwrap_or((rx, ry));
                    let _ = writeln!(out, "PT\t{rx}\t{ry}\t{gx}\t{gy}\t{bx}\t{by}");
                }
            }
            let _ = writeln!(out, "END");
        }
        out
    }

    /// Parse a `FILMDB 1` text database.
    pub fn from_text(text: &str) -> Result<Self, DbError> {
        let mut db = Self::new();
        let mut lines = text.lines().enumerate();
        let first = loop {
            match lines.next() {
                Some((_, l)) if l.trim().is_empty() || l.trim_start().starts_with('#') => continue,
                Some((idx, l)) => break (idx + 1, l.trim()),
                None => {
                    return Err(DbError::Parse {
                        line: 1,
                        message: "empty database".into(),
                    });
                }
            }
        };
        if first.1 != MAGIC {
            return Err(DbError::Parse {
                line: first.0,
                message: format!("expected '{MAGIC}', got '{}'", first.1),
            });
        }

        let mut current: Option<Profile> = None;
        let mut current_curve: Option<Curve> = None;

        for (idx, raw) in lines {
            let line_no = idx + 1;
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let parts: Vec<&str> = line.split('\t').collect();
            match parts[0] {
                "ALIAS" => {
                    if parts.len() != 3 {
                        return Err(DbError::Parse {
                            line: line_no,
                            message: "ALIAS requires 2 fields".into(),
                        });
                    }
                    db.add_source_alias(unescape_field(parts[1]), unescape_field(parts[2]));
                }
                "PROFILE" => {
                    if current.is_some() {
                        return Err(DbError::Parse {
                            line: line_no,
                            message: "nested PROFILE before END".into(),
                        });
                    }
                    if !(6..=7).contains(&parts.len()) {
                        return Err(DbError::Parse {
                            line: line_no,
                            message: "PROFILE requires 5 or 6 fields".into(),
                        });
                    }
                    let is_monochrome = parts.get(6).is_some_and(|&f| f == "mono");
                    current = Some(Profile {
                        source: unescape_field(parts[1]),
                        vendor: unescape_field(parts[2]),
                        brand: unescape_field(parts[3]),
                        film_type: unescape_field(parts[4]),
                        name: unescape_field(parts[5]),
                        curves: Vec::new(),
                        is_monochrome,
                        spans: None,
                    });
                }
                "SPAN" => {
                    let p = current.as_mut().ok_or_else(|| DbError::Parse {
                        line: line_no,
                        message: "SPAN outside PROFILE".into(),
                    })?;
                    if parts.len() != 4 {
                        return Err(DbError::Parse {
                            line: line_no,
                            message: "SPAN requires 3 numeric fields".into(),
                        });
                    }
                    let mut v = [0.0f64; 3];
                    for (slot, s) in v.iter_mut().zip(&parts[1..4]) {
                        *slot = s.parse::<f64>().map_err(|_| DbError::Parse {
                            line: line_no,
                            message: format!("invalid float '{s}'"),
                        })?;
                    }
                    p.spans = Some(v);
                }
                "CURVE" => {
                    if current.is_none() {
                        return Err(DbError::Parse {
                            line: line_no,
                            message: "CURVE outside PROFILE".into(),
                        });
                    }
                    if let Some(c) = current_curve.take()
                        && let Some(p) = current.as_mut()
                    {
                        p.curves.push(c);
                    }
                    current_curve = Some(Curve {
                        channels: [Vec::new(), Vec::new(), Vec::new()],
                    });
                }
                "PT" => {
                    if parts.len() != 7 {
                        return Err(DbError::Parse {
                            line: line_no,
                            message: "PT requires 6 numeric fields".into(),
                        });
                    }
                    let c = current_curve.as_mut().ok_or_else(|| DbError::Parse {
                        line: line_no,
                        message: "PT outside CURVE".into(),
                    })?;
                    let mut vals = [0.0f64; 6];
                    for (slot, s) in vals.iter_mut().zip(&parts[1..7]) {
                        *slot = s.parse::<f64>().map_err(|_| DbError::Parse {
                            line: line_no,
                            message: format!("invalid float '{s}'"),
                        })?;
                    }
                    c.channels[0].push((vals[0], vals[1]));
                    c.channels[1].push((vals[2], vals[3]));
                    c.channels[2].push((vals[4], vals[5]));
                }
                "END" => {
                    if let Some(c) = current_curve.take()
                        && let Some(p) = current.as_mut()
                    {
                        p.curves.push(c);
                    }
                    let p = current.take().ok_or_else(|| DbError::Parse {
                        line: line_no,
                        message: "END without PROFILE".into(),
                    })?;
                    db.upsert(p);
                }
                other => {
                    return Err(DbError::Parse {
                        line: line_no,
                        message: format!("unknown record '{other}'"),
                    });
                }
            }
        }
        if current.is_some() {
            return Err(DbError::Parse {
                line: text.lines().count(),
                message: "unterminated PROFILE (missing END)".into(),
            });
        }
        Ok(db)
    }

    /// Load a separate film-profile database file from disk.
    pub fn load_file(path: &Path) -> Result<Self, DbError> {
        let text = fs::read_to_string(path)?;
        Self::from_text(&text)
    }

    /// Save the film-profile database to a standalone file on disk.
    pub fn save_file(&self, path: &Path) -> Result<(), DbError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, self.to_text())?;
        Ok(())
    }
}

fn escape_field(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\t', "\\t")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn unescape_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_profile() -> Profile {
        Profile {
            source: "EpsonV700".into(),
            vendor: "Example".into(),
            brand: "Color".into(),
            film_type: "400".into(),
            name: "Example Color 400".into(),
            curves: vec![Curve {
                channels: [
                    vec![(0.0, 0.0), (0.5, 0.45), (1.0, 1.0)],
                    vec![(0.0, 0.0), (0.5, 0.50), (1.0, 1.0)],
                    vec![(0.0, 0.0), (0.5, 0.55), (1.0, 1.0)],
                ],
            }],
            is_monochrome: false,
            spans: None,
        }
    }

    #[test]
    fn roundtrip_and_source_alias() {
        let mut db = FilmProfileDb::new();
        db.insert_custom(sample_profile()).unwrap();
        // Duplicate custom insert must fail (negative spec §4.1).
        assert!(matches!(
            db.insert_custom(sample_profile()),
            Err(DbError::AlreadyExists(_))
        ));

        let text = db.to_text();
        let loaded = FilmProfileDb::from_text(&text).unwrap();
        // GT-X980 ("EpsonV800") resolves through alias to "EpsonV700".
        let p = loaded
            .get("EpsonV800", "Example", "Color", "400")
            .expect("aliased lookup");
        assert_eq!(p.name, "Example Color 400");
        assert_eq!(p.curves[0].channels[2][1], (0.5, 0.55));
    }

    #[test]
    fn missing_profile_falls_back_to_linear() {
        let db = FilmProfileDb::new();
        let p = db.get_or_default("UnknownScanner", "NoVendor", "NoBrand", "NoType");
        assert_eq!(p.name, "Linear");
        assert_eq!(p.curves[0].channels[0].len(), 2);
    }

    #[test]
    fn external_profiles_filmdb_loads_all_stocks() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../profiles.filmdb");
        let db = FilmProfileDb::load_file(&path).expect("profiles.filmdb must parse cleanly");
        assert!(db.vendors("EpsonV800").contains(&"Other"));
        assert!(db.vendors("EpsonV800").contains(&"Kodak"));
        assert!(db.vendors("EpsonV800").contains(&"Fujifilm"));
        let portra = db
            .get("EpsonV800", "Kodak", "Portra", "400")
            .expect("Kodak Portra 400 present");
        assert!(!portra.is_monochrome);
        assert_eq!(portra.curves.len(), 5);
        // each layer's density span, from the importer's SPAN line
        assert_eq!(portra.spans, Some([1.7018, 1.7196, 2.0771]));
        let again = FilmProfileDb::from_text(&db.to_text()).unwrap();
        assert_eq!(
            again
                .get("EpsonV800", "Kodak", "Portra", "400")
                .unwrap()
                .spans,
            portra.spans
        );
        assert!(db.len() >= 25);
        let fuji = db
            .get("EpsonV800", "Fujifilm", "Pro 400H", "400")
            .expect("Fujifilm Pro 400H present");
        assert!(!fuji.is_monochrome);
        assert_eq!(
            db.film_types("EpsonV800", "Other", "Other"),
            vec!["<Standard>", "<Monochrome>", "<Linear>"]
        );
    }
}
