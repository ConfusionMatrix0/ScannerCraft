//! Scanner registry (research/multi-scanner.md §1). IDs are discovery hints,
//! never permission to send commands. Only tested backends have a profile.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    EpsonEsci,
    EpsonInterface,
    EpsonLargeFormat,
    Canon9000,
    NikonCoolscan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Connection {
    Usb(u16, u16),
    FireWire,
}

impl std::fmt::Display for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Usb(v, p) => write!(f, "{v:04x}:{p:04x}"),
            Self::FireWire => f.write_str("IEEE 1394"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Reflective,
    Film,
    Glass,
    FilmGate,
}

#[derive(Debug)]
pub struct Capabilities {
    pub sources: &'static [Source],
    pub infrared: &'static [Source],
    pub prescan_ppi: &'static [u32],
    pub max_ppi: u32,
    pub sample_depths: &'static [u8],
    pub exposure_gain: bool,
}

impl Capabilities {
    pub fn next_prescan(&self, ppi: f32) -> Option<u32> {
        self.prescan_ppi
            .iter()
            .copied()
            .find(|&p| p as f32 >= ppi)
            .or_else(|| self.prescan_ppi.last().copied())
    }
}

#[derive(Debug)]
pub struct Model {
    pub key: &'static str,
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub family: Family,
    pub connection: Connection,
    pub capabilities: Option<&'static Capabilities>,
}

impl Model {
    pub fn status(&self) -> &'static str {
        match (self.capabilities, self.connection) {
            (Some(_), _) => "Scanning enabled",
            (None, Connection::Usb(..)) => "Recognized, scanning not supported yet",
            (None, Connection::FireWire) => "Catalog only",
        }
    }

    /// The maker and the model with its other names, for a saved file's Make and Model tags:
    /// "Epson" and "GT-X980 / Perfection V800 / Perfection V850".
    pub fn make_and_model(&self) -> (&'static str, String) {
        let (make, model) = self.name.split_once(' ').unwrap_or(("", self.name));
        let names: Vec<&str> = std::iter::once(model)
            .chain(self.aliases.iter().copied())
            .collect();
        (make, names.join(" / "))
    }

    pub fn label(&self) -> String {
        std::iter::once(self.name)
            .chain(self.aliases.iter().copied())
            .collect::<Vec<_>>()
            .join(" / ")
    }
}

// GT-X980 resolution query and film modes (Epson protocol §§1.1, 2.2).
pub static GT_X980_CAPS: Capabilities = Capabilities {
    sources: &[Source::Reflective, Source::Film, Source::Glass],
    infrared: &[Source::Film],
    prescan_ppi: &[
        50, 60, 72, 75, 80, 90, 100, 120, 133, 144, 150, 160, 175, 180, 200, 216, 240, 266, 300,
        320, 350, 360, 400, 480, 600, 720, 800, 900, 1200, 1600, 1800, 2400, 3200,
    ],
    max_ppi: 6400,
    sample_depths: &[8, 16],
    exposure_gain: true,
};

use Connection::{FireWire, Usb};
use Family::*;

pub static GT_X980: Model = Model {
    key: "gt-x980",
    name: "Epson GT-X980",
    aliases: &["Perfection V800", "Perfection V850"],
    family: EpsonEsci,
    connection: Usb(0x04b8, 0x0151),
    capabilities: Some(&GT_X980_CAPS),
};

const fn pending(
    key: &'static str,
    name: &'static str,
    aliases: &'static [&'static str],
    family: Family,
    connection: Connection,
) -> Model {
    Model {
        key,
        name,
        aliases,
        family,
        connection,
        capabilities: None,
    }
}

// [I] Candidate regional aliases and USB IDs await local hardware confirmation.
pub static MODELS: &[&Model] = &[
    &GT_X980,
    &pending(
        "gt-x830",
        "Epson GT-X830",
        &[],
        EpsonEsci,
        Usb(0x04b8, 0x0153),
    ),
    &pending(
        "v600",
        "Epson Perfection V600",
        &["GT-X820"],
        EpsonInterface,
        Usb(0x04b8, 0x013a),
    ),
    &pending(
        "v550",
        "Epson Perfection V550",
        &[],
        EpsonInterface,
        Usb(0x04b8, 0x013b),
    ),
    &pending(
        "12000xl",
        "Epson Expression 12000XL",
        &[],
        EpsonEsci,
        Usb(0x04b8, 0x015b),
    ),
    &pending(
        "13000xl",
        "Epson Expression 13000XL",
        &["DS-G30000"],
        EpsonLargeFormat,
        Usb(0x04b8, 0x018e),
    ),
    &pending(
        "9000f",
        "Canon CanoScan 9000F",
        &[],
        Canon9000,
        Usb(0x04a9, 0x1908),
    ),
    &pending(
        "9000f-mk2",
        "Canon CanoScan 9000F Mark II",
        &[],
        Canon9000,
        Usb(0x04a9, 0x190d),
    ),
    &pending(
        "ls-40",
        "Nikon LS-40 ED",
        &["Coolscan IV ED"],
        NikonCoolscan,
        Usb(0x04b0, 0x4000),
    ),
    &pending(
        "ls-50",
        "Nikon LS-50 ED",
        &["Coolscan V ED"],
        NikonCoolscan,
        Usb(0x04b0, 0x4001),
    ),
    &pending(
        "ls-5000",
        "Nikon LS-5000 ED",
        &["Super Coolscan 5000 ED"],
        NikonCoolscan,
        Usb(0x04b0, 0x4002),
    ),
    &pending(
        "ls-4000",
        "Nikon LS-4000 ED",
        &["Super Coolscan 4000 ED"],
        NikonCoolscan,
        FireWire,
    ),
    &pending(
        "ls-8000",
        "Nikon LS-8000 ED",
        &["Super Coolscan 8000 ED"],
        NikonCoolscan,
        FireWire,
    ),
    &pending(
        "ls-9000",
        "Nikon LS-9000 ED",
        &["Super Coolscan 9000 ED"],
        NikonCoolscan,
        FireWire,
    ),
];

pub fn by_usb(vid: u16, pid: u16) -> Option<&'static Model> {
    MODELS
        .iter()
        .copied()
        .find(|m| m.connection == Usb(vid, pid))
}

pub fn by_name(name: &str) -> Option<&'static Model> {
    let norm = |s: &str| {
        s.chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect::<String>()
    };
    let query = norm(name);
    MODELS.iter().copied().find(|m| {
        let brand = m.name.split_whitespace().next().unwrap_or_default();
        std::iter::once(m.key)
            .chain([m.name])
            .chain(m.aliases.iter().copied())
            .any(|n| {
                let n = norm(n);
                n == query
                    || n.strip_prefix(&norm(brand)) == Some(query.as_str())
                    || norm(brand) + &n == query
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_name_the_maker_and_every_model_name() {
        assert_eq!(
            GT_X980.make_and_model(),
            (
                "Epson",
                "GT-X980 / Perfection V800 / Perfection V850".into()
            )
        );
        for m in MODELS {
            let (make, model) = m.make_and_model();
            assert!(["Epson", "Canon", "Nikon"].contains(&make), "{}", m.name);
            assert!(!model.is_empty());
        }
    }
    #[test]
    fn identities_are_unique_and_scanning_is_opt_in() {
        assert_eq!(MODELS.len(), 14);
        for m in MODELS {
            assert_eq!(m.capabilities.is_some(), m.key == "gt-x980");
            for label in [m.name, m.key].into_iter().chain(m.aliases.iter().copied()) {
                assert_eq!(by_name(label).unwrap().key, m.key);
            }
            if let Usb(v, p) = m.connection {
                assert_eq!(by_usb(v, p).unwrap().key, m.key);
            }
        }
        assert!(by_usb(0x04b8, 0xffff).is_none());
        assert_eq!(by_name("Epson DS-G30000").unwrap().key, "13000xl");
        assert_eq!(by_name("LS 5000 ED").unwrap().key, "ls-5000");
    }
}
