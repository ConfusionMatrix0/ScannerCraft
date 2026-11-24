//! Control bytes and command letters (§0, §1, §2).

pub const ESC: u8 = 0x1B;
pub const FS: u8 = 0x1C;
pub const ACK: u8 = 0x06;
pub const NAK: u8 = 0x15;
pub const CAN: u8 = 0x18;

/// `FS F`: 16-byte device status (§1).
pub const CMD_STATUS: [u8; 2] = [FS, b'F'];
/// `FS I`: 80-byte identity (§1).
pub const CMD_IDENTITY: [u8; 2] = [FS, b'I'];
/// `ESC f`: extended ready status (§2 step 3).
pub const CMD_EXT_STATUS: [u8; 2] = [ESC, b'f'];
/// `ESC @`: initialise (§2 step 4).
pub const CMD_INIT: [u8; 2] = [ESC, b'@'];
/// `ESC F`: 4-byte status (§2 step 5).
pub const CMD_SHORT_STATUS: [u8; 2] = [ESC, b'F'];
/// `ESC D`: set bit depth (§1 probe).
pub const CMD_DEPTH: [u8; 2] = [ESC, b'D'];
/// `ESC z`: download a gamma table (§2 step 7).
pub const CMD_GAMMA_TABLE: [u8; 2] = [ESC, b'z'];
/// `FS W`: 64-byte settings block (§2 step 9).
pub const CMD_SETTINGS: [u8; 2] = [FS, b'W'];
/// `ESC Z`: gamma mode (§2 step 10).
pub const CMD_GAMMA_MODE: [u8; 2] = [ESC, b'Z'];
/// `FS G`: start scan (§2 step 11).
pub const CMD_START: [u8; 2] = [FS, b'G'];
/// `FS S`: read back the 64-byte settings block (§2.3).
pub const CMD_GET_SETTINGS: [u8; 2] = [FS, b'S'];
/// `ESC #`: the post-cancel / infrared re-arm command, 32 transformed bytes (§2.3).
pub const CMD_REARM: [u8; 2] = [ESC, b'#'];
/// `ESC p`: focus position (§4).
pub const CMD_FOCUS: [u8; 2] = [ESC, b'p'];
/// `ESC q`: read focus result (§4).
pub const CMD_FOCUS_RESULT: [u8; 2] = [ESC, b'q'];

/// Value sent with `ESC p` to request autofocus (§4).
pub const FOCUS_AUTO: u8 = 0xFF;
