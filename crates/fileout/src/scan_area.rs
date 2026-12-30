//! The full-bed marker: a file that holds the whole scan area of a holder, recorded in the
//! file's XMP packet under ScannerCraft's own namespace (output spec §5g).
//!
//! A user may scan the whole bed once and save it (usually as RAW or RAW + IR) to cut the
//! frames from it later. When ScannerCraft opens such a file it treats it like a prescan
//! of that holder: frames can be found and drawn on it, and Batch Save writes each frame
//! (ui spec §5g). The marker says which scan area the file covers, at what resolution, and
//! how the image was turned when it was saved, so the loader can turn it back into the
//! scanner's orientation.

use std::path::Path;

use crate::film_base::{prefix_for, property};

/// Namespace URI (output spec §5g). Readers match on [`NS_URI_END`], never on the prefix.
pub const NS_URI: &str = "http://confusionmatrix0.github.io/scannercraft/ns/scan/1.0/";
/// The part of the URI that identifies it (see [`crate::film_base::NS_URI_END`]).
pub const NS_URI_END: &str = ".github.io/scannercraft/ns/scan/1.0/";
/// Preferred prefix for [`NS_URI`].
pub const NS_PREFIX: &str = "scscan";
/// Layout version written by this build.
pub const VERSION: u32 = 1;

/// The GT-X980's base resolution: scan areas are reported in pixels at this resolution
/// (protocol spec §6.1, verified on hardware).
pub const BASE_RESOLUTION: u32 = 4800;

/// The scan area a full-bed file covers (output spec §5g, `Area`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BedArea {
    /// The flatbed (Reflective).
    Reflective,
    /// The film area with a holder (TPU).
    FilmHolder,
    /// The film area for film on the glass (TPU2).
    FilmGlass,
}

impl BedArea {
    pub const ALL: [BedArea; 3] = [BedArea::FilmHolder, BedArea::FilmGlass, BedArea::Reflective];

    fn as_str(self) -> &'static str {
        match self {
            Self::Reflective => "Reflective",
            Self::FilmHolder => "FilmHolder",
            Self::FilmGlass => "FilmGlass",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "Reflective" => Self::Reflective,
            "FilmHolder" => Self::FilmHolder,
            "FilmGlass" => Self::FilmGlass,
            _ => return None,
        })
    }

    /// The area's size in pixels at [`BASE_RESOLUTION`], scanner orientation (width
    /// across the carriage, height along it). The GT-X980's identity reply (protocol spec
    /// §6.1, verified on hardware).
    pub fn base_pixels(self) -> (u32, u32) {
        match self {
            Self::Reflective => (40_800, 56_160),
            Self::FilmHolder => (28_320, 46_560),
            Self::FilmGlass => (38_400, 48_000),
        }
    }

    /// The area's size in pixels at `dpi`, as the scanner reports it: `base × dpi ÷ 4800`,
    /// rounded down (protocol spec §1).
    pub fn pixels_at(self, dpi: u32) -> (u32, u32) {
        let (w, h) = self.base_pixels();
        let at = |v: u32| (u64::from(v) * u64::from(dpi) / u64::from(BASE_RESOLUTION)) as u32;
        (at(w), at(h))
    }
}

/// How the saved image was turned from the scanner's orientation (output spec §5g):
/// first `turns` quarter turns clockwise, then a left-right mirror, then a top-bottom
/// mirror.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Turned {
    pub turns: u8,
    pub flip_h: bool,
    pub flip_v: bool,
}

impl Turned {
    /// True when the saved image's width and height are swapped against the scanner's.
    pub fn swaps(self) -> bool {
        self.turns % 2 == 1
    }
}

/// The full-bed block (output spec §5g).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanAreaXmp {
    pub area: BedArea,
    /// Scan resolution in ppi.
    pub resolution: u32,
    /// The area's pixel size in scanner orientation (before `turned`).
    pub width: u32,
    pub height: u32,
    pub turned: Turned,
}

/// Why a block was not accepted (output spec §5g, Reading on load).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    #[error("no ScannerCraft scan-area block")]
    Absent,
    #[error("scan-area block: {0}")]
    Invalid(&'static str),
}

fn bool_str(b: bool) -> &'static str {
    if b { "True" } else { "False" }
}

impl ScanAreaXmp {
    /// The block as one `rdf:Description` element with its own namespace declaration.
    pub fn rdf_description(&self) -> String {
        let p = NS_PREFIX;
        let mut s = format!("<rdf:Description rdf:about=\"\"\n  xmlns:{p}=\"{NS_URI}\">\n");
        let mut simple = |name: &str, v: &str| {
            s.push_str(&format!("  <{p}:{name}>{v}</{p}:{name}>\n"));
        };
        simple("Version", &VERSION.to_string());
        simple("FullBed", "True");
        simple("Area", self.area.as_str());
        simple("Resolution", &self.resolution.to_string());
        simple("AreaWidth", &self.width.to_string());
        simple("AreaHeight", &self.height.to_string());
        simple("Turns", &(self.turned.turns % 4).to_string());
        simple("FlipH", bool_str(self.turned.flip_h));
        simple("FlipV", bool_str(self.turned.flip_v));
        s.push_str("</rdf:Description>\n");
        s
    }

    /// Read the block from an XMP packet and check it against the file's pixel size
    /// `(file_w, file_h)` as stored (output spec §5g, Reading on load). A block that fails
    /// any check is rejected whole.
    pub fn from_xmp(xmp: &str, file_w: u32, file_h: u32) -> Result<Self, ParseError> {
        let Some(p) = prefix_for(xmp, NS_URI_END) else {
            return Err(ParseError::Absent);
        };
        let get = |name: &str| property(xmp, &p, name);
        let int = |name: &str| get(name).and_then(|v| v.trim().parse::<u64>().ok());
        let flag = |name: &str| get(name).map(|v| v.trim().eq_ignore_ascii_case("true"));
        let version = int("Version").ok_or(ParseError::Invalid("no Version"))?;
        if version < 1 {
            return Err(ParseError::Invalid("bad Version"));
        }
        if flag("FullBed") != Some(true) {
            return Err(ParseError::Invalid("not a full-bed scan"));
        }
        let area = get("Area")
            .and_then(|v| BedArea::parse(v.trim()))
            .ok_or(ParseError::Invalid("unknown Area"))?;
        let small = |name: &'static str| -> Result<u32, ParseError> {
            int(name)
                .filter(|&v| v > 0 && v <= u64::from(u32::MAX))
                .map(|v| v as u32)
                .ok_or(ParseError::Invalid(name))
        };
        let resolution = small("Resolution")?;
        let width = small("AreaWidth")?;
        let height = small("AreaHeight")?;
        let turns = int("Turns").unwrap_or(0);
        if turns > 3 {
            return Err(ParseError::Invalid("Turns"));
        }
        let turned = Turned {
            turns: turns as u8,
            flip_h: flag("FlipH").unwrap_or(false),
            flip_v: flag("FlipV").unwrap_or(false),
        };
        let (sw, sh) = if turned.swaps() {
            (file_h, file_w)
        } else {
            (file_w, file_h)
        };
        if (sw, sh) != (width, height) {
            return Err(ParseError::Invalid(
                "the image is not the size it was saved at",
            ));
        }
        Ok(Self {
            area,
            resolution,
            width,
            height,
            turned,
        })
    }
}

/// How an opened file was recognised as a full-bed scan (output spec §5g).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FullBed {
    /// From the file's own block.
    Marked(ScanAreaXmp),
    /// From its pixel size alone (no block): the area it matches, and whether it matched
    /// with width and height swapped (the turn's direction is then unknown).
    BySize { area: BedArea, swapped: bool },
}

impl FullBed {
    pub fn area(&self) -> BedArea {
        match self {
            Self::Marked(m) => m.area,
            Self::BySize { area, .. } => *area,
        }
    }
}

/// The size fallback (output spec §5g): a file with no block whose pixel size, at its own
/// resolution, is one of the scan areas within 1 % (or 2 pixels) on each side. The film
/// areas are tried first, then the flatbed.
pub fn match_size(file_w: u32, file_h: u32, dpi: u32) -> Option<FullBed> {
    if dpi == 0 {
        return None;
    }
    let near = |a: u32, b: u32| {
        let tol = (f64::from(b) * 0.01).max(2.0);
        (f64::from(a) - f64::from(b)).abs() <= tol
    };
    for area in BedArea::ALL {
        let (w, h) = area.pixels_at(dpi);
        if near(file_w, w) && near(file_h, h) {
            return Some(FullBed::BySize {
                area,
                swapped: false,
            });
        }
        if near(file_w, h) && near(file_h, w) {
            return Some(FullBed::BySize {
                area,
                swapped: true,
            });
        }
    }
    None
}

/// Recognise a full-bed file (output spec §5g, Reading on load): its embedded block, else
/// a sidecar XMP file, else its pixel size at `dpi` (`None` when the file has no
/// resolution). `Err` for a block that fails its checks: the caller notes it in the log
/// and treats the file as an ordinary image; the size fallback is not tried then.
pub fn recognise(
    path: &Path,
    embedded: Option<&str>,
    file_w: u32,
    file_h: u32,
    dpi: Option<u32>,
) -> Result<Option<FullBed>, ParseError> {
    let mut packets: Vec<String> = embedded.map(str::to_string).into_iter().collect();
    for p in crate::film_base::sidecar_paths(path) {
        if let Ok(x) = std::fs::read_to_string(&p) {
            packets.push(x);
        }
    }
    for x in &packets {
        match ScanAreaXmp::from_xmp(x, file_w, file_h) {
            Ok(m) => return Ok(Some(FullBed::Marked(m))),
            Err(ParseError::Absent) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(dpi.and_then(|d| match_size(file_w, file_h, d)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::film_base::{FilmBaseState, FilmBaseXmp, xmp_packet_blocks};

    fn sample() -> ScanAreaXmp {
        let (w, h) = BedArea::FilmHolder.pixels_at(2400);
        ScanAreaXmp {
            area: BedArea::FilmHolder,
            resolution: 2400,
            width: w,
            height: h,
            turned: Turned {
                turns: 3,
                flip_h: false,
                flip_v: false,
            },
        }
    }

    #[test]
    fn area_sizes_follow_the_identity_reply() {
        assert_eq!(BedArea::FilmHolder.pixels_at(300), (1770, 2910));
        assert_eq!(BedArea::FilmHolder.pixels_at(2400), (14_160, 23_280));
        assert_eq!(BedArea::Reflective.pixels_at(4800), (40_800, 56_160));
    }

    #[test]
    fn round_trip_with_the_film_block_and_turned_size() {
        let m = sample();
        let film = FilmBaseXmp {
            grey_film: false,
            base: Some(vec![0.3, 0.1, 0.07]),
            state: FilmBaseState::Auto,
            readings: 4,
            sides: 2,
            scale: 1.0,
            clear_end: vec![0.25, 0.08, 0.04],
            dense_end: vec![0.01, 0.004, 0.002],
        };
        let x = xmp_packet_blocks(None, &[film.rdf_description(), m.rdf_description()]);
        assert!(x.contains("<scscan:Area>FilmHolder</scscan:Area>"));
        // a quarter turn: the file is stored with width and height swapped
        assert_eq!(ScanAreaXmp::from_xmp(&x, m.height, m.width).unwrap(), m);
        assert_eq!(FilmBaseXmp::from_xmp(&x, 3).unwrap(), film);
        // the same block on an image of another size (cropped later) is rejected
        assert!(matches!(
            ScanAreaXmp::from_xmp(&x, m.width, m.height),
            Err(ParseError::Invalid(_))
        ));
        assert_eq!(
            ScanAreaXmp::from_xmp(&film.rdf_description(), 1, 1),
            Err(ParseError::Absent)
        );
    }

    #[test]
    fn size_fallback_matches_within_one_percent() {
        let (w, h) = BedArea::FilmHolder.pixels_at(1200);
        assert_eq!(
            match_size(w + 3, h - 5, 1200),
            Some(FullBed::BySize {
                area: BedArea::FilmHolder,
                swapped: false
            })
        );
        assert_eq!(
            match_size(h, w, 1200),
            Some(FullBed::BySize {
                area: BedArea::FilmHolder,
                swapped: true
            })
        );
        // a single 35 mm frame is not a bed
        assert_eq!(match_size(3400, 2270, 2400), None);
        assert_eq!(match_size(w, h, 0), None);
    }
}
