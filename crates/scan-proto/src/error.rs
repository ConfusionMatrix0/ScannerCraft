use std::time::Duration;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("transport error: {0}")]
    Transport(#[from] std::io::Error),

    #[error("command {cmd:02X?}: expected ACK, got {got:#04x}")]
    NotAcknowledged { cmd: [u8; 2], got: u8 },

    #[error("reply too short: {what} needs {need} bytes, got {got}")]
    ShortReply {
        what: &'static str,
        need: usize,
        got: usize,
    },

    #[error("scanner reported a fatal error (extended status {0:#04x})")]
    Fatal(u8),

    #[error("scanner not ready after {0:?}")]
    Timeout(Duration),

    #[error("scanner status check failed after ESC @ (status byte {0:#04x})")]
    BadStatus(u8),

    #[error("block {index} ended with error flag {flag:#04x}")]
    BlockError { index: u32, flag: u8 },

    #[error("invalid scan transfer: {reason}")]
    InvalidTransfer { reason: &'static str },

    #[error("invalid settings: {0}")]
    InvalidSettings(&'static str),

    #[error("autofocus failed")]
    FocusFailed,

    #[error("not implemented yet: {0}")]
    Unimplemented(&'static str),
}
