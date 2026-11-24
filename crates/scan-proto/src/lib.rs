//! ESC/I command layer for the Epson GT-X980 (Perfection V800/V850).
//!
//! Implements `research/epson-scan-protocol.md`. Section numbers in the docs
//! below (§n) refer to that spec.
//!
//! The crate does no I/O of its own: it drives any [`Transport`] (a pair of bulk pipes)
//! and waits through a [`Delay`], so the whole sequence can be tested against a scripted
//! fake scanner.

pub mod block;
pub mod bytes;
pub mod error;
pub mod gamma;
pub mod replies;
pub mod session;
pub mod settings;
pub mod transport;

pub use error::{Error, Result};
pub use replies::{DeviceStatus, Identity, StartReply};
pub use session::{BlockFlow, Phase, Session, rearm_payload};
pub use settings::{ColorMode, ScanSettings, Source};
pub use transport::{Delay, StdDelay, Transport};

/// USB vendor id of Seiko Epson.
pub const EPSON_VID: u16 = 0x04b8;
/// USB product id of the GT-X980 / Perfection V800 / V850 (§0).
pub const GT_X980_PID: u16 = 0x0151;
