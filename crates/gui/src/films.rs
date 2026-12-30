//! The film lists of the Negative panel, and how the film and the color depth follow each
//! other (negative spec §4.2 "Choosing a film").

use imgproc::negative::db::FilmProfileDb;

use crate::build::SCANNER_SOURCE;
use crate::state::{Depth, FrameSettings, Tool};

/// Vendor and type of the built-in films that stand for no particular one.
const GENERIC: &str = "Other";

/// The name of a built-in generic film; `None` for a film stock.
fn generic_name(vendor: &str, brand: &str, film_type: &str) -> Option<&'static str> {
    if (vendor, brand) != (GENERIC, GENERIC) {
        return None;
    }
    match film_type {
        "<Standard>" => Some("Generic color film"),
        "<Monochrome>" => Some("Generic B&W film"),
        "<Linear>" => Some("Linear (no film curve)"),
        _ => None,
    }
}

/// A film's full name: "Kodak Portra 400", "Generic color film".
pub fn film_name(vendor: &str, brand: &str, film_type: &str) -> String {
    match generic_name(vendor, brand, film_type) {
        Some(n) => n.into(),
        None => format!("{vendor} {brand} {film_type}"),
    }
}

/// A line of the Type list: a brand with its speeds, or one of the generic films.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeEntry {
    pub brand: String,
    /// The film types (speeds) of this kind, at least one.
    pub isos: Vec<String>,
    /// The name of a generic film, which has no speed to choose.
    pub generic: Option<&'static str>,
}

impl TypeEntry {
    pub fn label(&self) -> &str {
        self.generic.unwrap_or(&self.brand)
    }

    pub fn holds(&self, s: &FrameSettings) -> bool {
        self.brand == s.neg_type && self.isos.contains(&s.neg_iso)
    }
}

/// The films of `vendor`: the color ones, or the black-and-white ones.
pub fn types(db: &FilmProfileDb, vendor: &str, mono: bool) -> Vec<TypeEntry> {
    let mut out = Vec::new();
    for brand in db.brands(SCANNER_SOURCE, vendor) {
        let (mut generic, mut isos) = (Vec::new(), Vec::new());
        for t in db.film_types(SCANNER_SOURCE, vendor, brand) {
            if !is_kind(db, vendor, brand, t, mono) {
                continue;
            }
            match generic_name(vendor, brand, t) {
                Some(n) => generic.push(TypeEntry {
                    brand: brand.into(),
                    isos: vec![t.into()],
                    generic: Some(n),
                }),
                None => isos.push(t.to_string()),
            }
        }
        // the standard film before the linear one
        generic.sort_by_key(|e| e.isos[0] == "<Linear>");
        out.append(&mut generic);
        if !isos.is_empty() {
            out.push(TypeEntry {
                brand: brand.into(),
                isos,
                generic: None,
            });
        }
    }
    out
}

fn is_kind(db: &FilmProfileDb, vendor: &str, brand: &str, film_type: &str, mono: bool) -> bool {
    db.get(SCANNER_SOURCE, vendor, brand, film_type)
        .is_some_and(|p| p.is_monochrome == mono)
}

/// Take the film `entry` of `vendor`, with the speed it had if the film comes in it.
/// The color depth follows the film: returns what to tell the user when it had to change.
pub fn choose(
    s: &mut FrameSettings,
    vendor: &str,
    entry: &TypeEntry,
    mono: bool,
    raw_color_ok: bool,
) -> Option<String> {
    s.neg_vendor = vendor.into();
    s.neg_type.clone_from(&entry.brand);
    if !entry.isos.contains(&s.neg_iso) {
        s.neg_iso.clone_from(&entry.isos[0]);
    }
    // B&W Mix makes gray pictures of color films
    if mono == s.depth.is_gray() || (!mono && s.active(Tool::ColorToGray)) {
        return None;
    }
    let depth = match s.depth {
        Depth::To24 => Depth::Gray8,
        Depth::Bits48 => Depth::Gray16,
        Depth::Raw48 | Depth::Raw48Ir => Depth::GrayRaw16,
        Depth::Gray8 => Depth::To24,
        Depth::GrayRaw16 if raw_color_ok => Depth::Raw48,
        Depth::Gray16 | Depth::GrayRaw16 => Depth::Bits48,
    };
    s.set_depth(depth);
    Some(format!(
        "Color depth set to {}, because {} is a {} film.",
        depth.menu_label(),
        film_name(&s.neg_vendor, &s.neg_type, &s.neg_iso),
        if mono { "B&W" } else { "color" }
    ))
}

/// Give `s` a film that exists and suits its color depth, after the depth or the film list
/// changed. Returns `None` when the film stays, else what to tell the user.
pub fn follow_depth(s: &mut FrameSettings, db: &FilmProfileDb) -> Option<String> {
    let current = db.get(SCANNER_SOURCE, &s.neg_vendor, &s.neg_type, &s.neg_iso);
    let mono = match current {
        Some(p) if p.is_monochrome == s.depth.is_gray() => return None,
        // B&W Mix makes gray pictures of color films
        Some(p) if !p.is_monochrome && s.active(Tool::ColorToGray) => return None,
        Some(_) => s.depth.is_gray(),
        None => s.depth.is_gray() && !s.active(Tool::ColorToGray),
    };
    // the same vendor and type when they come in this kind, else no particular film
    let list = types(db, &s.neg_vendor, mono);
    if let Some(e) = list.iter().find(|e| e.brand == s.neg_type) {
        if !e.isos.contains(&s.neg_iso) {
            s.neg_iso.clone_from(&e.isos[0]);
        }
    } else {
        s.neg_vendor = GENERIC.into();
        s.neg_type = GENERIC.into();
        s.neg_iso = if mono { "<Monochrome>" } else { "<Standard>" }.into();
    }
    Some(format!(
        "Film set to {}, because the color depth is {}.",
        film_name(&s.neg_vendor, &s.neg_type, &s.neg_iso),
        s.depth.menu_label()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> FilmProfileDb {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../profiles.filmdb");
        let mut db = FilmProfileDb::new();
        db.merge(FilmProfileDb::load_file(&path).unwrap());
        db
    }

    fn film(s: &FrameSettings) -> String {
        film_name(&s.neg_vendor, &s.neg_type, &s.neg_iso)
    }

    fn pick(s: &mut FrameSettings, vendor: &str, label: &str, mono: bool) -> Option<String> {
        let list = types(&db(), vendor, mono);
        let e = list.iter().find(|e| e.label() == label).unwrap();
        choose(s, vendor, e, mono, true)
    }

    #[test]
    fn every_film_is_listed_once_in_its_group() {
        let db = db();
        let mut n = 0;
        for v in db.vendors(SCANNER_SOURCE) {
            for mono in [false, true] {
                n += types(&db, v, mono)
                    .iter()
                    .map(|e| e.isos.len())
                    .sum::<usize>();
            }
        }
        assert_eq!(n, db.profiles_for_source(SCANNER_SOURCE).len());
        let labels = |v, mono| -> Vec<String> {
            types(&db, v, mono)
                .iter()
                .map(|e| e.label().to_string())
                .collect()
        };
        assert_eq!(labels("Kodak", true), ["5222", "Tri-X"]);
        assert!(labels("Kodak", false).contains(&"Portra".to_string()));
        assert_eq!(
            labels(GENERIC, false),
            ["Generic color film", "Linear (no film curve)"]
        );
        assert_eq!(labels(GENERIC, true), ["Generic B&W film"]);
    }

    #[test]
    fn the_depth_follows_the_film_and_says_so() {
        let mut s = FrameSettings::default();
        s.set_depth(Depth::Bits48);
        assert_eq!(pick(&mut s, "Kodak", "Portra", false), None);
        let note = pick(&mut s, "Kodak", "Tri-X", true).unwrap();
        assert_eq!(
            note,
            "Color depth set to 16 Bit (B&W), because Kodak Tri-X 400 is a B&W film."
        );
        assert_eq!(
            (s.depth, film(&s)),
            (Depth::Gray16, "Kodak Tri-X 400".into())
        );
        assert_eq!(follow_depth(&mut s, &db()), None);
        assert!(
            pick(&mut s, "Kodak", "Gold", false)
                .unwrap()
                .contains("48 Bit")
        );
        assert_eq!(s.depth, Depth::Bits48);
        // RAW stays RAW, 8 bit stays 8 bit
        for (from, to) in [
            (Depth::Raw48Ir, Depth::GrayRaw16),
            (Depth::Raw48, Depth::GrayRaw16),
            (Depth::To24, Depth::Gray8),
        ] {
            s.set_depth(from);
            pick(&mut s, "Kodak", "Tri-X", true).unwrap();
            assert_eq!(s.depth, to);
            pick(&mut s, "Kodak", "Gold", false).unwrap();
        }
    }

    #[test]
    fn the_film_follows_the_depth_and_says_so() {
        let mut s = FrameSettings::default();
        assert_eq!(film(&s), "Generic color film");
        s.set_depth(Depth::Gray16);
        assert_eq!(
            follow_depth(&mut s, &db()).unwrap(),
            "Film set to Generic B&W film, because the color depth is 16 Bit (B&W)."
        );
        s.set_depth(Depth::Bits48);
        follow_depth(&mut s, &db()).unwrap();
        assert_eq!(film(&s), "Generic color film");
        // Tri-X has no color version, and no other film is guessed
        pick(&mut s, "Kodak", "Tri-X", true);
        s.set_depth(Depth::To24);
        follow_depth(&mut s, &db()).unwrap();
        assert_eq!(film(&s), "Generic color film");
        // a film that is no longer in the list
        s.neg_vendor = "Deleted".into();
        assert!(follow_depth(&mut s, &db()).is_some());
        assert_eq!(follow_depth(&mut s, &db()), None);
    }

    #[test]
    fn black_and_white_mix_keeps_a_color_film() {
        let mut s = FrameSettings::default();
        pick(&mut s, "Kodak", "Portra", false);
        s.neg_iso = "400".into();
        s.tools.push(Tool::ColorToGray);
        s.c2g_on = true;
        assert!(s.sync_gray_output() && s.depth.is_gray());
        assert_eq!(follow_depth(&mut s, &db()), None);
        assert_eq!(film(&s), "Kodak Portra 400");
        assert_eq!(pick(&mut s, "Kodak", "Gold", false), None);
        assert!(s.depth.is_gray());
    }
}
