//! The film base of a RAW negative, recorded in the file's XMP packet under ScannerCraft's
//! own namespace (output spec §5f).
//!
//! A RAW negative is saved uninverted. When its frame is cropped inside the picture, the
//! file holds no bare film, so the base measured around the frame on the prescan is
//! written into the file for inversion later. No standard field exists for it (TIFF, Exif,
//! IPTC and DNG have none), so it lives in our own XMP namespace.

use std::path::{Path, PathBuf};

use crate::meta::Metadata;

/// Namespace URI (output spec §5f). Readers match on [`NS_URI_END`], never on the prefix.
pub const NS_URI: &str = "http://confusionmatrix0.github.io/scannercraft/ns/film/1.0/";
/// The part of the URI that identifies it. The account in front of it may differ: it
/// changed before the first release, and files saved earlier must stay readable.
pub const NS_URI_END: &str = ".github.io/scannercraft/ns/film/1.0/";
/// Preferred prefix for [`NS_URI`].
pub const NS_PREFIX: &str = "scfilm";
/// Layout version written by this build.
pub const VERSION: u32 = 1;

/// How the film base was found (output spec §5f, `FilmBaseState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilmBaseState {
    /// Found automatically on the bare film around the frame.
    Auto,
    /// Picked by the user from strips around the click.
    Picked,
    /// Picked by the user, from the 1 mm square alone.
    PickedSquare,
    /// The automatic search found no bare film.
    NotFound,
}

impl FilmBaseState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Picked => "Picked",
            Self::PickedSquare => "PickedSquare",
            Self::NotFound => "NotFound",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "Auto" => Self::Auto,
            "Picked" => Self::Picked,
            "PickedSquare" => Self::PickedSquare,
            "NotFound" => Self::NotFound,
            _ => return None,
        })
    }
}

/// The film base block of a RAW negative (output spec §5f). Every level is the channel's
/// value ÷ the file's full scale (65535 for 16-bit data), in the units of the file's own
/// stored samples, one item per channel in file order.
#[derive(Debug, Clone, PartialEq)]
pub struct FilmBaseXmp {
    /// `FilmType`: B&W film (`Grey`) rather than color.
    pub grey_film: bool,
    /// `FilmBase`; `None` when the state is `NotFound`.
    pub base: Option<Vec<f64>>,
    pub state: FilmBaseState,
    /// Strips the median came from (0 for a 1 mm square or `NotFound`).
    pub readings: u32,
    /// Frame sides that contributed (0–4).
    pub sides: u8,
    /// Exposure ratio applied from prescan to final scan.
    pub scale: f64,
    /// The in-frame clear end (negative spec §5.4).
    pub clear_end: Vec<f64>,
    /// The in-frame dense end `OrangeMaskBlack`.
    pub dense_end: Vec<f64>,
}

/// Why a block was not accepted (output spec §5f, Reading on load).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    #[error("no ScannerCraft film block")]
    Absent,
    #[error("film block: {0}")]
    Invalid(&'static str),
}

/// A Real as written: `.` decimal point, no exponent, 6 decimals (output spec §5f).
fn real(v: f64) -> String {
    format!("{v:.6}")
}

fn seq(name: &str, vals: &[f64]) -> String {
    let items: String = vals
        .iter()
        .map(|&v| format!("<rdf:li>{}</rdf:li>", real(v)))
        .collect();
    format!("  <{NS_PREFIX}:{name}><rdf:Seq>{items}</rdf:Seq></{NS_PREFIX}:{name}>\n")
}

impl FilmBaseXmp {
    /// Channel count of the block (`Channels`).
    pub fn channels(&self) -> usize {
        self.clear_end.len()
    }

    /// The block as one `rdf:Description` element with its own namespace declaration.
    pub fn rdf_description(&self) -> String {
        let p = NS_PREFIX;
        let mut s = format!("<rdf:Description rdf:about=\"\"\n  xmlns:{p}=\"{NS_URI}\">\n");
        let simple = |s: &mut String, name: &str, v: &str| {
            s.push_str(&format!("  <{p}:{name}>{v}</{p}:{name}>\n"));
        };
        simple(&mut s, "Version", &VERSION.to_string());
        simple(&mut s, "Negative", "True");
        simple(
            &mut s,
            "FilmType",
            if self.grey_film { "Grey" } else { "Color" },
        );
        simple(&mut s, "Channels", &self.channels().to_string());
        simple(&mut s, "Encoding", "Linear");
        if let Some(b) = &self.base
            && self.state != FilmBaseState::NotFound
        {
            s.push_str(&seq("FilmBase", b));
        }
        simple(&mut s, "FilmBaseState", self.state.as_str());
        simple(&mut s, "FilmBaseReadings", &self.readings.to_string());
        simple(&mut s, "FilmBaseSides", &self.sides.to_string());
        simple(&mut s, "FilmBaseScale", &real(self.scale));
        s.push_str(&seq("FilmBaseClearEnd", &self.clear_end));
        s.push_str(&seq("FilmBaseDenseEnd", &self.dense_end));
        s.push_str("</rdf:Description>\n");
        s
    }

    /// Read the block from an XMP packet and check it against the file's channel count
    /// (output spec §5f, Reading on load). A block that fails any check is rejected whole.
    pub fn from_xmp(xmp: &str, channels: usize) -> Result<Self, ParseError> {
        let Some(p) = prefix_for(xmp, NS_URI_END) else {
            return Err(ParseError::Absent);
        };
        let get = |name: &str| property(xmp, &p, name);
        let int = |name: &str| get(name).and_then(|v| v.trim().parse::<u64>().ok());
        let version = int("Version").ok_or(ParseError::Invalid("no Version"))?;
        if version < 1 {
            return Err(ParseError::Invalid("bad Version"));
        }
        if get("Negative").map(|v| v.trim().eq_ignore_ascii_case("true")) != Some(true) {
            return Err(ParseError::Invalid("not a negative"));
        }
        let ch = int("Channels").ok_or(ParseError::Invalid("no Channels"))? as usize;
        if ch != channels || !(ch == 1 || ch == 3) {
            return Err(ParseError::Invalid("channel count differs from the image"));
        }
        let levels = |name: &str| -> Result<Option<Vec<f64>>, ParseError> {
            let Some(raw) = get(name) else {
                return Ok(None);
            };
            let v: Vec<f64> = seq_items(&raw)
                .iter()
                .map(|t| t.trim().parse::<f64>())
                .collect::<Result<_, _>>()
                .map_err(|_| ParseError::Invalid("a level is not a number"))?;
            if v.len() != ch || v.iter().any(|x| !x.is_finite() || *x <= 0.0 || *x > 1.0) {
                return Err(ParseError::Invalid("a level is out of range"));
            }
            Ok(Some(v))
        };
        let state = get("FilmBaseState")
            .and_then(|v| FilmBaseState::parse(v.trim()))
            .ok_or(ParseError::Invalid("no FilmBaseState"))?;
        let base = levels("FilmBase")?;
        if state != FilmBaseState::NotFound && base.is_none() {
            return Err(ParseError::Invalid("no FilmBase"));
        }
        let clear_end = levels("FilmBaseClearEnd")?.ok_or(ParseError::Invalid("no clear end"))?;
        let dense_end = levels("FilmBaseDenseEnd")?.ok_or(ParseError::Invalid("no dense end"))?;
        let scale = get("FilmBaseScale")
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(1.0);
        Ok(Self {
            grey_film: get("FilmType").is_some_and(|v| v.trim() == "Grey"),
            base: if state == FilmBaseState::NotFound {
                None
            } else {
                base
            },
            state,
            readings: int("FilmBaseReadings")
                .unwrap_or(0)
                .min(u64::from(u32::MAX)) as u32,
            sides: int("FilmBaseSides").unwrap_or(0).min(4) as u8,
            scale,
            clear_end,
            dense_end,
        })
    }
}

/// A complete XMP packet holding the user's metadata, the film base block, or both.
pub fn xmp_packet(meta: Option<&Metadata>, film: Option<&FilmBaseXmp>) -> String {
    let blocks: Vec<String> = film.map(FilmBaseXmp::rdf_description).into_iter().collect();
    xmp_packet_blocks(meta, &blocks)
}

/// A complete XMP packet holding the user's metadata (if any) and our own
/// `rdf:Description` blocks (output spec §5f, §5g). Empty when there is neither.
pub fn xmp_packet_blocks(meta: Option<&Metadata>, blocks: &[String]) -> String {
    if blocks.is_empty() {
        return meta.map(Metadata::xmp_packet).unwrap_or_default();
    }
    let desc: String = blocks.concat();
    match meta {
        Some(m) if !m.is_empty() => {
            let s = m.xmp_packet();
            match s.rfind("</rdf:RDF>") {
                Some(at) => format!("{}{desc}{}", &s[..at], &s[at..]),
                None => s,
            }
        }
        _ => format!(
            "<?xpacket begin=\"\u{FEFF}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
             <x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
             <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n\
             {desc}</rdf:RDF>\n</x:xmpmeta>\n<?xpacket end=\"w\"?>"
        ),
    }
}

/// Sidecar XMP files another tool may have written for `path`: `<name>.xmp`, then
/// `<name>.<ext>.xmp` (output spec §5f).
pub fn sidecar_paths(path: &Path) -> Vec<PathBuf> {
    let mut out = vec![path.with_extension("xmp")];
    let mut long = path.as_os_str().to_owned();
    long.push(".xmp");
    out.push(PathBuf::from(long));
    out
}

/// The film base for a file: from its embedded XMP packet, else from a sidecar XMP file
/// (output spec §5f, Reading on load). `Err(Absent)` when neither has a block.
pub fn read_for_file(
    path: &Path,
    embedded: Option<&str>,
    channels: usize,
) -> Result<FilmBaseXmp, ParseError> {
    if let Some(x) = embedded {
        match FilmBaseXmp::from_xmp(x, channels) {
            Err(ParseError::Absent) => {}
            other => return other,
        }
    }
    for p in sidecar_paths(path) {
        if let Ok(x) = std::fs::read_to_string(&p) {
            match FilmBaseXmp::from_xmp(&x, channels) {
                Err(ParseError::Absent) => {}
                other => return other,
            }
        }
    }
    Err(ParseError::Absent)
}

// ---- a small tolerant reader for our own properties -------------------------------------
//
// The packet may have been rewritten by another program: the prefix may differ, simple
// properties may be attributes of `rdf:Description`, and quotes may be single or double.

/// The prefix bound by an `xmlns:` declaration to an `http://` URI ending in `uri_end`, if any.
pub(crate) fn prefix_for(xmp: &str, uri_end: &str) -> Option<String> {
    let mut rest = xmp;
    while let Some(i) = rest.find("xmlns:") {
        let after = &rest[i + 6..];
        let eq = after.find('=')?;
        let name = after[..eq].trim();
        let val = after[eq + 1..].trim_start();
        let q = val.chars().next()?;
        if (q == '"' || q == '\'')
            && let Some(end) = val[1..].find(q)
            && val[1..1 + end].starts_with("http://")
            && val[1..1 + end].ends_with(uri_end)
            && !name.is_empty()
        {
            return Some(name.to_string());
        }
        rest = after;
    }
    None
}

/// The text content of element `<p:name>` (inner XML, for a Seq), or the value of the
/// attribute `p:name="…"`.
pub(crate) fn property(xmp: &str, p: &str, name: &str) -> Option<String> {
    let qn = format!("{p}:{name}");
    let open = format!("<{qn}");
    let mut from = 0;
    while let Some(i) = xmp[from..].find(&open) {
        let start = from + i + open.len();
        // the element name must end here
        let next = xmp[start..].chars().next()?;
        if next == '>' || next.is_whitespace() || next == '/' {
            let gt = start + xmp[start..].find('>')?;
            if xmp[..gt].ends_with('/') {
                return None;
            }
            let close = format!("</{qn}>");
            let end = gt + 1 + xmp[gt + 1..].find(&close)?;
            return Some(unescape(&xmp[gt + 1..end]));
        }
        from = start;
    }
    // attribute form
    let attr = format!("{qn}=");
    let mut from = 0;
    while let Some(i) = xmp[from..].find(&attr) {
        let at = from + i;
        let before = xmp[..at].chars().last();
        if before.is_some_and(char::is_whitespace) {
            let val = &xmp[at + attr.len()..];
            let q = val.chars().next()?;
            if q == '"' || q == '\'' {
                let end = val[1..].find(q)?;
                return Some(unescape(&val[1..1 + end]));
            }
        }
        from = at + attr.len();
    }
    None
}

/// The items of an `rdf:Seq` (any prefix): the text of each `…:li` element. A plain value
/// with no list is one item.
fn seq_items(inner: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = inner;
    while let Some(lt) = rest.find('<') {
        let tag_end = match rest[lt..].find('>') {
            Some(e) => lt + e,
            None => break,
        };
        let tag = &rest[lt + 1..tag_end];
        let is_li_open = !tag.starts_with('/')
            && tag
                .split_whitespace()
                .next()
                .is_some_and(|n| n == "li" || n.ends_with(":li"));
        if is_li_open {
            let body = &rest[tag_end + 1..];
            let Some(close) = body.find('<') else { break };
            out.push(body[..close].trim().to_string());
            rest = &body[close..];
        } else {
            rest = &rest[tag_end + 1..];
        }
    }
    if out.is_empty() && !inner.contains('<') && !inner.trim().is_empty() {
        out.push(inner.trim().to_string());
    }
    out
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> FilmBaseXmp {
        FilmBaseXmp {
            grey_film: false,
            base: Some(vec![0.306012, 0.114003, 0.074001]),
            state: FilmBaseState::Auto,
            readings: 58,
            sides: 2,
            scale: 1.0,
            clear_end: vec![0.249, 0.083, 0.042],
            dense_end: vec![0.01, 0.004, 0.002],
        }
    }

    #[test]
    fn round_trip_alone_and_with_metadata() {
        let f = sample();
        let alone = xmp_packet(None, Some(&f));
        assert!(alone.contains("<scfilm:FilmBaseState>Auto</scfilm:FilmBaseState>"));
        assert!(alone.contains("<rdf:li>0.306012</rdf:li>"));
        assert_eq!(FilmBaseXmp::from_xmp(&alone, 3).unwrap(), f);
        let m = Metadata {
            title: "Roll 7".into(),
            ..Default::default()
        };
        let both = xmp_packet(Some(&m), Some(&f));
        assert!(both.contains("Roll 7"));
        assert_eq!(FilmBaseXmp::from_xmp(&both, 3).unwrap(), f);
        // metadata alone carries no block
        let meta_only = xmp_packet(Some(&m), None);
        assert_eq!(
            FilmBaseXmp::from_xmp(&meta_only, 3),
            Err(ParseError::Absent)
        );
    }

    #[test]
    fn six_decimals_keep_every_16_bit_level() {
        for level in [1u32, 2, 257, 20055, 65534, 65535] {
            let v = f64::from(level) / 65535.0;
            let back: f64 = real(v).parse().unwrap();
            assert_eq!((back * 65535.0).round() as u32, level);
        }
    }

    #[test]
    fn not_found_has_no_base() {
        let f = FilmBaseXmp {
            base: None,
            state: FilmBaseState::NotFound,
            readings: 0,
            sides: 0,
            ..sample()
        };
        let x = xmp_packet(None, Some(&f));
        assert!(!x.contains("scfilm:FilmBase>"));
        assert_eq!(FilmBaseXmp::from_xmp(&x, 3).unwrap(), f);
    }

    #[test]
    fn files_saved_under_another_account_name_are_read() {
        assert!(NS_URI.ends_with(NS_URI_END));
        let x = xmp_packet(None, Some(&sample()));
        let renamed = x.replace(NS_URI, &format!("http://someone-else{NS_URI_END}"));
        assert_ne!(x, renamed);
        assert_eq!(FilmBaseXmp::from_xmp(&renamed, 3).unwrap(), sample());
        // another layout version or another namespace is not ours
        for other in [
            "http://a.github.io/scannercraft/ns/film/2.0/",
            "http://a.b/film/1.0/",
        ] {
            assert!(matches!(
                FilmBaseXmp::from_xmp(&x.replace(NS_URI, other), 3),
                Err(ParseError::Absent)
            ));
        }
    }

    #[test]
    fn other_prefix_and_attribute_form_are_read() {
        // as another program might rewrite it: a different prefix, simple properties as
        // attributes, single quotes
        let x = format!(
            "<x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#'>\
             <rdf:Description rdf:about='' xmlns:fb='{NS_URI}' fb:Version='1' fb:Negative='True' \
             fb:FilmType='Grey' fb:Channels='1' fb:Encoding='Linear' fb:FilmBaseState='Picked' \
             fb:FilmBaseReadings='7' fb:FilmBaseSides='0' fb:FilmBaseScale='1.000000'>\
             <fb:FilmBase><rdf:Seq><rdf:li>0.350000</rdf:li></rdf:Seq></fb:FilmBase>\
             <fb:FilmBaseClearEnd><rdf:Seq><rdf:li>0.3</rdf:li></rdf:Seq></fb:FilmBaseClearEnd>\
             <fb:FilmBaseDenseEnd><rdf:Seq><rdf:li>0.02</rdf:li></rdf:Seq></fb:FilmBaseDenseEnd>\
             </rdf:Description></rdf:RDF></x:xmpmeta>"
        );
        let f = FilmBaseXmp::from_xmp(&x, 1).unwrap();
        assert!(f.grey_film);
        assert_eq!(f.state, FilmBaseState::Picked);
        assert_eq!(f.base, Some(vec![0.35]));
        assert_eq!(f.readings, 7);
    }

    #[test]
    fn invalid_blocks_are_rejected_whole() {
        let good = xmp_packet(None, Some(&sample()));
        // channel count differs from the image
        assert!(matches!(
            FilmBaseXmp::from_xmp(&good, 1),
            Err(ParseError::Invalid(_))
        ));
        // a level out of range
        let bad = good.replace("0.306012", "1.500000");
        assert!(matches!(
            FilmBaseXmp::from_xmp(&bad, 3),
            Err(ParseError::Invalid(_))
        ));
        // not a negative
        let pos = good.replace(">True<", ">False<");
        assert!(matches!(
            FilmBaseXmp::from_xmp(&pos, 3),
            Err(ParseError::Invalid(_))
        ));
    }

    #[test]
    fn sidecar_is_read_when_nothing_is_embedded() {
        let dir = std::env::temp_dir().join(format!("film-base-sidecar-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let img = dir.join("frame.tif");
        std::fs::write(dir.join("frame.xmp"), xmp_packet(None, Some(&sample()))).unwrap();
        assert_eq!(read_for_file(&img, None, 3).unwrap(), sample());
        // an embedded block wins over the sidecar
        let picked = FilmBaseXmp {
            state: FilmBaseState::Picked,
            ..sample()
        };
        let emb = xmp_packet(None, Some(&picked));
        assert_eq!(read_for_file(&img, Some(&emb), 3).unwrap(), picked);
        std::fs::remove_dir_all(&dir).ok();
    }
}
