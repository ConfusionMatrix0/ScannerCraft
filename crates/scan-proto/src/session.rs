//! The command exchanges and the one-pass scan sequence (§2).

use std::time::Duration;

use log::{debug, trace};

use crate::block::lines_per_block;
use crate::bytes::*;
use crate::gamma::{Channel, linear_table};
use crate::replies::{DeviceStatus, Identity, StartReply};
use crate::settings::{ColorMode, ScanSettings};
use crate::transport::{Delay, Transport};
use crate::{Error, Result};

/// Per-block cap including its flag (GT-X980 blocks are at most 16 MiB).
const MAX_BLOCK_BYTES: usize = 64 * 1024 * 1024;

/// Poll interval for lamp, ready and start waits.
pub const POLL: Duration = Duration::from_millis(500);
/// Give up waiting for warm-up after this long (§2 step 3).
pub const WARMUP_LIMIT: Duration = Duration::from_secs(60);
/// Give up waiting for `FS G` to report ready after this long (§2 step 11).
pub const START_LIMIT: Duration = Duration::from_secs(120);
/// Wait after triggering autofocus (§4).
pub const AUTOFOCUS_SETTLE: Duration = Duration::from_secs(2);

/// What the data-loop sink wants after a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockFlow {
    Continue,
    Cancel,
}

/// What the scanner is doing before a pass's data arrives (for progress display).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// The lamp status reports busy: the lamp is warming up (§2 step 2).
    WarmingUp,
    /// Lamp ready; waiting for the scanner to finish calibrating before data.
    Calibrating,
}

/// An open command session with the scanner.
///
/// The caller is responsible for exclusive access to the device for the whole pass
/// (the USB layer claims the interface).
pub struct Session<T, D> {
    io: T,
    delay: D,
}

impl<T: Transport, D: Delay> Session<T, D> {
    pub fn new(io: T, delay: D) -> Self {
        Self { io, delay }
    }

    pub fn into_inner(self) -> (T, D) {
        (self.io, self.delay)
    }

    // ---- primitive exchanges -------------------------------------------------------

    fn read_vec(&mut self, n: usize) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; n];
        self.io.read_exact(&mut buf)?;
        Ok(buf)
    }

    fn read_byte(&mut self) -> Result<u8> {
        let mut b = [0u8; 1];
        self.io.read_exact(&mut b)?;
        Ok(b[0])
    }

    fn expect_ack(&mut self, cmd: [u8; 2]) -> Result<()> {
        match self.read_byte()? {
            ACK => Ok(()),
            got => Err(Error::NotAcknowledged { cmd, got }),
        }
    }

    /// The underlying transport (diagnostics, recovery).
    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.io
    }

    /// Query with a variable-length reply: a 4-byte header `[STX, status, len lo, len hi]`
    /// followed by `len` data bytes [I: the usual ESC/I information-reply framing].
    /// Returns the status byte and the data.
    pub fn query_variable(&mut self, cmd: [u8; 2]) -> Result<(u8, Vec<u8>)> {
        trace!("query {cmd:02X?} (variable)");
        self.io.write_all(&cmd)?;
        let head = self.read_vec(4)?;
        let len = usize::from(u16::from_le_bytes([head[2], head[3]]));
        debug!("{cmd:02X?} header {head:02X?}, {len} data bytes");
        let data = self.read_vec(len)?;
        Ok((head[1], data))
    }

    /// Query: send the 2-byte command, read a fixed-length reply.
    pub fn query(&mut self, cmd: [u8; 2], reply_len: usize) -> Result<Vec<u8>> {
        trace!("query {cmd:02X?} ({reply_len} bytes)");
        self.io.write_all(&cmd)?;
        self.read_vec(reply_len)
    }

    /// Send a command that is answered with `ACK`.
    pub fn command(&mut self, cmd: [u8; 2]) -> Result<()> {
        trace!("command {cmd:02X?}");
        self.io.write_all(&cmd)?;
        self.expect_ack(cmd)
    }

    /// "Set n bytes" (and the `FS`-prefixed extended set): command → ACK → payload → ACK.
    pub fn set(&mut self, cmd: [u8; 2], payload: &[u8]) -> Result<()> {
        self.command(cmd)?;
        trace!("payload {} bytes", payload.len());
        self.io.write_all(payload)?;
        self.expect_ack(cmd)
    }

    /// Re-arm infrared (protocol spec §2.3): read the settings block back with `FS S`,
    /// transform its first 32 bytes ([`rearm_payload`]) and send them with `ESC #`.
    /// [HW 2026-11-24: after an aborted pass the scanner answered infrared requests with
    /// the visible pass; this exchange restored real infrared at once.]
    pub fn rearm_infrared(&mut self) -> Result<()> {
        let reply = self.query(crate::bytes::CMD_GET_SETTINGS, 64)?;
        let payload = rearm_payload(&reply);
        self.set(crate::bytes::CMD_REARM, &payload)
    }

    // ---- capability discovery (§1) -------------------------------------------------

    pub fn device_status(&mut self) -> Result<DeviceStatus> {
        let b = self.query(CMD_STATUS, DeviceStatus::LEN)?;
        DeviceStatus::parse(&b)
    }

    pub fn identity(&mut self) -> Result<Identity> {
        let b = self.query(CMD_IDENTITY, Identity::LEN)?;
        Identity::parse(&b)
    }

    /// Probe the maximum bit depth by trying 16, 15, … 8 with `ESC D` until one is
    /// acknowledged, then set the depth back to 8. Returns `None` if none is accepted.
    pub fn probe_max_depth(&mut self) -> Result<Option<u8>> {
        let mut found = None;
        for depth in (8..=16u8).rev() {
            self.command(CMD_DEPTH)?;
            self.io.write_all(&[depth])?;
            match self.read_byte()? {
                ACK => {
                    found = Some(depth);
                    break;
                }
                NAK => continue,
                got => {
                    return Err(Error::NotAcknowledged {
                        cmd: CMD_DEPTH,
                        got,
                    });
                }
            }
        }
        self.set(CMD_DEPTH, &[8])?;
        debug!("max depth: {found:?}");
        Ok(found)
    }

    // ---- waits (§2 steps 2–5) ------------------------------------------------------

    /// Poll `FS F` until the lamp is no longer busy.
    pub fn wait_lamp(&mut self) -> Result<()> {
        self.wait_lamp_or_cancel(&mut || false).map(|_| ())
    }

    /// [`Self::wait_lamp`] that also stops early when `is_cancelled()` turns true.
    /// Returns `false` if cancelled. Only status queries are sent while waiting, so
    /// stopping here needs no exchange with the scanner.
    fn wait_lamp_or_cancel(&mut self, is_cancelled: &mut dyn FnMut() -> bool) -> Result<bool> {
        self.wait_lamp_observed(is_cancelled, &mut |_| {})
    }

    fn poll_again(&mut self, started: std::time::Instant, limit: Duration) -> Result<()> {
        let elapsed = self.delay.now().duration_since(started);
        if elapsed < limit {
            self.delay.sleep(POLL.min(limit - elapsed));
        }
        let elapsed = self.delay.now().duration_since(started);
        if elapsed >= limit {
            return Err(Error::Timeout(elapsed));
        }
        Ok(())
    }

    fn wait_lamp_observed(
        &mut self,
        is_cancelled: &mut dyn FnMut() -> bool,
        on_phase: &mut dyn FnMut(Phase),
    ) -> Result<bool> {
        let started = self.delay.now();
        let mut warming = false;
        loop {
            if is_cancelled() {
                return Ok(false);
            }
            let status = self.device_status()?;
            let elapsed = self.delay.now().duration_since(started);
            if elapsed >= WARMUP_LIMIT {
                return Err(Error::Timeout(elapsed));
            }
            if !status.lamp_busy {
                return Ok(true);
            }
            if !warming {
                warming = true;
                on_phase(Phase::WarmingUp);
            }
            self.poll_again(started, WARMUP_LIMIT)?;
        }
    }

    /// One `ESC f` exchange. Returns the first extended-status byte.
    ///
    /// Reply: 4-byte header; 4 more bytes unless header byte 0 is `0x02`; then 42 bytes
    /// of extended status. [I] The busy (0x02) and fatal (0x80) bits are read from the
    /// first extended-status byte.
    fn ext_status(&mut self) -> Result<u8> {
        let head = self.query(CMD_EXT_STATUS, 4)?;
        if head[0] != 0x02 {
            self.read_vec(4)?;
        }
        let ext = self.read_vec(42)?;
        Ok(ext[0])
    }

    /// Poll `ESC f` until not busy; fail on the fatal bit or after 60 s.
    pub fn wait_ready(&mut self) -> Result<()> {
        self.wait_ready_or_cancel(&mut || false).map(|_| ())
    }

    /// [`Self::wait_ready`] that also stops early when `is_cancelled()` turns true.
    /// Returns `false` if cancelled (status queries only, so nothing to undo).
    fn wait_ready_or_cancel(&mut self, is_cancelled: &mut dyn FnMut() -> bool) -> Result<bool> {
        let started = self.delay.now();
        loop {
            if is_cancelled() {
                return Ok(false);
            }
            let s = self.ext_status()?;
            if s & 0x80 != 0 {
                return Err(Error::Fatal(s));
            }
            let elapsed = self.delay.now().duration_since(started);
            if elapsed >= WARMUP_LIMIT {
                return Err(Error::Timeout(elapsed));
            }
            if s & 0x02 == 0 {
                return Ok(true);
            }
            self.poll_again(started, WARMUP_LIMIT)?;
        }
    }

    /// `ESC @`, then the `ESC F` check: `(b1 & 0xC0) == 0` and `b1 & 0x02` set.
    pub fn initialize(&mut self) -> Result<()> {
        self.command(CMD_INIT)?;
        let s = self.query(CMD_SHORT_STATUS, 4)?;
        let b1 = s[1];
        if b1 & 0xC0 != 0 || b1 & 0x02 == 0 {
            return Err(Error::BadStatus(b1));
        }
        Ok(())
    }

    // ---- pass set-up (§2 steps 7–11) -----------------------------------------------

    /// Send one linear gamma table per plane.
    pub fn send_gamma_tables(&mut self, color: ColorMode, gain: f64) -> Result<()> {
        let channels: &[Channel] = match color {
            ColorMode::Mono => &[Channel::Mono],
            _ => &[Channel::Red, Channel::Green, Channel::Blue],
        };
        for &ch in channels {
            self.set(CMD_GAMMA_TABLE, &linear_table(ch, gain))?;
        }
        Ok(())
    }

    pub fn send_settings(&mut self, s: &ScanSettings) -> Result<()> {
        s.validate()?;
        self.set(CMD_SETTINGS, &s.encode())
    }

    pub fn set_gamma_mode(&mut self, s: &ScanSettings) -> Result<()> {
        self.set(CMD_GAMMA_MODE, &[s.gamma.byte()])
    }

    /// `FS G`, retried every 500 ms while the scanner reports "not ready" (up to 120 s).
    pub fn start(&mut self) -> Result<StartReply> {
        let started = self.delay.now();
        loop {
            let r = StartReply::parse(&self.query(CMD_START, StartReply::LEN)?)?;
            if !r.not_ready {
                let elapsed = self.delay.now().duration_since(started);
                if elapsed >= START_LIMIT {
                    self.abort_transfer(&r)?;
                    return Err(Error::Timeout(elapsed));
                }
                debug!("start: {r:?}");
                return Ok(r);
            }
            self.poll_again(started, START_LIMIT)?;
        }
    }

    fn abort_transfer(&mut self, start: &StartReply) -> Result<()> {
        // CAN belongs at a block boundary. Drain only the bounded first block;
        // never allocate or wait for an untrusted oversized length.
        let first = start.bytes_in_block(0) as usize;
        if !start.not_ready && (1..MAX_BLOCK_BYTES).contains(&first) {
            let mut scratch = [0u8; 8192];
            let mut left = first + 1;
            while left > 0 {
                let take = left.min(scratch.len());
                self.io.read_exact(&mut scratch[..take])?;
                left -= take;
            }
            self.io.write_all(&[CAN])?;
            self.expect_ack([CAN, 0])?;
        } else if !start.not_ready {
            let _ = self.io.write_all(&[CAN]);
        }
        Ok(())
    }

    /// The data loop (§2 step 12). Each block is `n + 1` bytes; the trailing byte is an
    /// error flag. The sink sees the payload only. Returns `false` if cancelled.
    pub fn read_blocks<F>(
        &mut self,
        start: &StartReply,
        expected: usize,
        mut sink: F,
    ) -> Result<bool>
    where
        F: FnMut(u32, &[u8]) -> BlockFlow,
    {
        // Protocol section 2 steps 11-12: verify the complete transfer before
        // delivering any data. A short pass cannot be reinterpreted as 8-bit.
        let announced = start.total_bytes();
        let malformed = start.not_ready
            || announced == 0
            || announced != expected as u64
            || (start.block_count > 0 && start.block_bytes == 0)
            || (start.block_count == u32::MAX && start.last_block_bytes != 0)
            // [HW] An exact multiple may end with a full-sized extra block (§2 step 11).
            || (start.block_count > 0 && start.last_block_bytes > start.block_bytes)
            || start.last_block_bytes as usize >= MAX_BLOCK_BYTES;
        if malformed || start.bytes_in_block(0) as usize >= MAX_BLOCK_BYTES {
            self.abort_transfer(start)?;
            return Err(Error::InvalidTransfer {
                reason: "block sizes or count disagree with requested scan",
            });
        }
        let mut buf = Vec::new();
        for index in 0..start.total_blocks() {
            let n = start.bytes_in_block(index) as usize;
            let Some(alloc) = n.checked_add(1).filter(|&a| a <= MAX_BLOCK_BYTES) else {
                return Err(Error::Transport(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("scanner reported oversized block {index} ({n} bytes)"),
                )));
            };
            buf.resize(alloc, 0);
            self.io.read_exact(&mut buf)?;
            let flag = buf[n];
            if flag != 0 {
                // Stop the scanner before reporting the error.
                self.io.write_all(&[CAN])?;
                let _ = self.expect_ack([CAN, 0]);
                return Err(Error::BlockError { index, flag });
            }
            match sink(index, &buf[..n]) {
                BlockFlow::Continue => self.io.write_all(&[ACK])?,
                BlockFlow::Cancel => {
                    self.io.write_all(&[CAN])?;
                    self.expect_ack([CAN, 0])?;
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    // ---- focus (§4) ----------------------------------------------------------------

    /// Fixed focus position 0–254.
    pub fn set_focus(&mut self, position: u8) -> Result<()> {
        self.set(CMD_FOCUS, &[position.min(254)])
    }

    /// Trigger autofocus and read the result.
    ///
    /// The caller performs the strip pre-scan first (§4 step 1).
    pub fn autofocus(&mut self) -> Result<u8> {
        self.set(CMD_FOCUS, &[FOCUS_AUTO])?;
        self.delay.sleep(AUTOFOCUS_SETTLE);
        let r = self.query(CMD_FOCUS_RESULT, 6)?;
        if r[4] & 0x01 != 0 {
            return Err(Error::FocusFailed);
        }
        Ok(r[5])
    }

    // ---- whole pass ----------------------------------------------------------------

    /// Run one pass: steps 2–12 of §2 (focus excluded). `settings.lines_per_block` is
    /// recomputed from the area if it is 0.
    ///
    /// An infrared pass is an ordinary pass with source 3 (`Source::TpuInfrared`); no
    /// extra exchange is needed (protocol spec §2.2, [HW]).
    pub fn scan_pass<F>(&mut self, settings: &ScanSettings, gain: f64, sink: F) -> Result<bool>
    where
        F: FnMut(u32, &[u8]) -> BlockFlow,
    {
        self.scan_pass_cancellable(settings, gain, || false, sink)
    }

    /// Like [`Self::scan_pass`], but also stops when `is_cancelled()` turns true.
    ///
    /// Where the cancel takes effect:
    /// - **Lamp warm-up and ready wait:** at once. Only status queries have been sent, and
    ///   nothing has been started, so no exchange is needed.
    /// - **Calibration (`FS G` "not ready" polling):** not here. The protocol spec defines
    ///   a cancel only inside the data loop (§2 step 12: `CAN` after a block, then `ACK`,
    ///   [HW]-verified in §6), so polling continues until the scanner is ready, and the
    ///   pass is then cancelled after the first block.
    /// - **Data loop:** after the block in progress, the same way.
    pub fn scan_pass_cancellable<C, F>(
        &mut self,
        settings: &ScanSettings,
        gain: f64,
        is_cancelled: C,
        sink: F,
    ) -> Result<bool>
    where
        C: FnMut() -> bool,
        F: FnMut(u32, &[u8]) -> BlockFlow,
    {
        self.scan_pass_observed(settings, gain, is_cancelled, |_| {}, sink)
    }

    /// Like [`Self::scan_pass_cancellable`], and also reports what the scanner is doing
    /// before data arrives: [`Phase::WarmingUp`] while the lamp status says busy (§2
    /// step 2), then [`Phase::Calibrating`] from the ready wait until the first block (the
    /// scanner calibrates while `FS G` reports "not ready").
    pub fn scan_pass_observed<C, P, F>(
        &mut self,
        settings: &ScanSettings,
        gain: f64,
        mut is_cancelled: C,
        mut on_phase: P,
        mut sink: F,
    ) -> Result<bool>
    where
        C: FnMut() -> bool,
        P: FnMut(Phase),
        F: FnMut(u32, &[u8]) -> BlockFlow,
    {
        let expected = settings.payload_bytes()?;
        let mut s = settings.clone();
        if s.lines_per_block == 0 {
            s.lines_per_block = lines_per_block(
                s.width,
                s.height,
                s.color.planes(),
                s.bytes_per_sample(),
                s.color == ColorMode::ColorReflective,
            );
        }
        s.validate()?;
        if !self.wait_lamp_observed(&mut is_cancelled, &mut on_phase)? {
            return Ok(false);
        }
        on_phase(Phase::Calibrating);
        if !self.wait_ready_or_cancel(&mut is_cancelled)? || is_cancelled() {
            return Ok(false);
        }
        self.initialize()?;
        self.send_gamma_tables(s.color, gain)?;
        self.send_settings(&s)?;
        self.set_gamma_mode(&s)?;
        let start = self.start()?;
        self.read_blocks(&start, expected, |i, d| {
            if is_cancelled() {
                BlockFlow::Cancel
            } else {
                sink(i, d)
            }
        })
    }
}

/// The `ESC #` payload from an `FS S` reply (protocol spec §2.3): for byte `i` of the
/// first 32, `rol3(ror3(reply[i] ^ K1[i % 5]) ^ K2[i % 8])`, which equals
/// `reply[i] ^ K1[i % 5] ^ rol3(K2[i % 8])`.
pub fn rearm_payload(reply: &[u8]) -> [u8; 32] {
    const K1: [u8; 5] = [0xC6, 0x30, 0xB8, 0x53, 0x9C];
    const K2: [u8; 8] = [0x81, 0x79, 0xF9, 0x44, 0x97, 0x1A, 0x5D, 0x36];
    std::array::from_fn(|i| {
        let b = reply.get(i).copied().unwrap_or(0) ^ K1[i % 5];
        (b.rotate_right(3) ^ K2[i % 8]).rotate_left(3)
    })
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    use super::*;

    #[test]
    fn rearm_payload_matches_the_exchange_the_scanner_accepted() {
        // FS S reply and ESC # payload from the GT-X980, 2026-11-24 [HW]
        let reply = [
            0x2C, 0x01, 0x00, 0x00, 0x2C, 0x01, 0x00, 0x00, 0x23, 0x03, 0x00, 0x00, 0xD0, 0x05,
            0x00, 0x00, 0x76, 0x00, 0x00, 0x00, 0x76, 0x00, 0x00, 0x00, 0x12, 0x10, 0x03, 0x00,
            0x20, 0x03, 0x00, 0x00, 0x01, 0x80,
        ];
        let want = [
            0xE6, 0xFA, 0x77, 0x71, 0x0C, 0x17, 0xDA, 0x09, 0x7C, 0x54, 0x09, 0x12, 0xD4, 0x86,
            0x76, 0x77, 0x4A, 0x73, 0x9C, 0xBE, 0x0C, 0xE0, 0x52, 0xE2, 0x82, 0x1D, 0xFC, 0x9A,
            0xCF, 0x4F, 0x2C, 0x81,
        ];
        assert_eq!(rearm_payload(&reply), want);
    }
    use crate::settings::{GammaMode, Source};

    /// A scripted scanner: replies to each 2-byte command and ACKs payloads.
    #[derive(Default)]
    struct Fake {
        out: VecDeque<u8>,
        log: Vec<Vec<u8>>,
        expect_payload: bool,
        lamp_busy_polls: u32,
        idle: bool,
        elapsed: Option<Rc<Cell<Duration>>>,
        start_not_ready: u32,
        blocks: Vec<Vec<u8>>,
        block_flags: Vec<u8>,
        cancelled: bool,
        next_block: usize,
        /// Set when `FS G` is first sent (models a cancel pressed mid-calibration).
        on_start: Option<Rc<Cell<bool>>>,
    }

    impl Fake {
        /// Queue the next block (payload + error flag); a real scanner sends a block only
        /// after the previous one was acknowledged.
        fn push_next_block(&mut self) {
            if let Some(blk) = self.blocks.get(self.next_block) {
                self.out.extend(blk.clone());
                self.out
                    .push_back(*self.block_flags.get(self.next_block).unwrap_or(&0));
                self.next_block += 1;
            }
        }

        fn start_reply(&self) -> Vec<u8> {
            // This fixture encodes an extra block only when the last one is shorter.
            let mut b = vec![0u8; 14];
            if self.start_not_ready > 0 {
                b[1] = 0x80;
            }
            let first = self.blocks.first().map_or(0, |v| v.len()) as u32;
            let last = self.blocks.last().map_or(0, |v| v.len()) as u32;
            let (full, extra) = if self.blocks.len() > 1 && last != first {
                (self.blocks.len() as u32 - 1, last)
            } else {
                (self.blocks.len() as u32, 0)
            };
            b[2..6].copy_from_slice(&first.to_le_bytes());
            b[6..10].copy_from_slice(&full.to_le_bytes());
            b[10..14].copy_from_slice(&extra.to_le_bytes());
            b
        }
    }

    impl Transport for Fake {
        fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
            self.log.push(data.to_vec());
            if self.expect_payload {
                self.expect_payload = false;
                self.out.push_back(ACK);
                return Ok(());
            }
            match data {
                [ACK] => self.push_next_block(),
                [CAN] => {
                    self.cancelled = true;
                    self.out.push_back(ACK);
                }
                [FS, b'F'] => {
                    if self.idle {
                        self.out.extend(crate::replies::IDLE_PACKET.repeat(4));
                        return Ok(());
                    }
                    let mut r = [0u8; 16];
                    if self.lamp_busy_polls > 0 {
                        self.lamp_busy_polls -= 1;
                        r[0] = 0x02;
                    }
                    self.out.extend(r);
                }
                [ESC, b'f'] => {
                    self.out.extend([0x02, 0, 0, 0]);
                    self.out.extend([0u8; 42]);
                }
                [ESC, b'@'] => self.out.push_back(ACK),
                [ESC, b'F'] => self.out.extend([0x02, 0x02, 0, 0]),
                [FS, b'G'] => {
                    if let Some(flag) = &self.on_start {
                        flag.set(true);
                    }
                    let r = self.start_reply();
                    self.start_not_ready = self.start_not_ready.saturating_sub(1);
                    let ready = r[1] == 0;
                    self.out.extend(r);
                    if ready {
                        self.push_next_block();
                    }
                }
                [_, _] => {
                    self.out.push_back(ACK);
                    self.expect_payload = true;
                }
                _ => panic!("unexpected write {data:02X?}"),
            }
            Ok(())
        }

        fn read_exact(&mut self, buf: &mut [u8]) -> std::io::Result<()> {
            if let Some(time) = &self.elapsed {
                time.set(time.get() + Duration::from_secs(41));
            }
            for b in buf.iter_mut() {
                *b = self
                    .out
                    .pop_front()
                    .ok_or(std::io::ErrorKind::UnexpectedEof)?;
            }
            Ok(())
        }
    }

    struct CountDelay(Duration, std::time::Instant);
    impl Default for CountDelay {
        fn default() -> Self {
            Self(Duration::ZERO, std::time::Instant::now())
        }
    }
    impl Delay for CountDelay {
        fn now(&self) -> std::time::Instant {
            self.1 + self.0
        }
        fn sleep(&mut self, d: Duration) {
            self.0 += d;
        }
    }

    fn settings() -> ScanSettings {
        ScanSettings {
            x_dpi: 300,
            y_dpi: 300,
            left: 0,
            top: 0,
            width: 4,
            height: 2,
            color: ColorMode::Color,
            depth: 8,
            source: Source::Tpu,
            speed: 0,
            lines_per_block: 0,
            gamma: GammaMode::UserLinear,
        }
    }

    #[test]
    fn phases_report_lamp_warm_up_then_calibration() {
        let run = |lamp_busy_polls| {
            let fake = Fake {
                lamp_busy_polls,
                blocks: vec![vec![1; 10], vec![2; 10], vec![3; 4]],
                ..Default::default()
            };
            let mut s = Session::new(fake, CountDelay::default());
            let mut phases = Vec::new();
            let mut first_block_after = None;
            s.scan_pass_observed(
                &settings(),
                1.0,
                || false,
                |p| phases.push(p),
                |_, _| {
                    first_block_after.get_or_insert(());
                    BlockFlow::Continue
                },
            )
            .unwrap();
            assert!(first_block_after.is_some());
            phases
        };
        // a cold lamp: warming up (once), then calibrating
        assert_eq!(run(3), vec![Phase::WarmingUp, Phase::Calibrating]);
        // a warm lamp: straight to calibrating
        assert_eq!(run(0), vec![Phase::Calibrating]);
    }
    #[test]
    fn full_pass_delivers_blocks_in_order() {
        let fake = Fake {
            lamp_busy_polls: 2,
            start_not_ready: 1,
            blocks: vec![vec![1; 10], vec![2; 10], vec![3; 4]],
            ..Default::default()
        };
        let mut s = Session::new(fake, CountDelay::default());
        let mut got = Vec::new();
        let done = s
            .scan_pass(&settings(), 1.0, |i, d| {
                got.push((i, d.to_vec()));
                BlockFlow::Continue
            })
            .unwrap();
        assert!(done);
        assert_eq!(
            got,
            vec![(0, vec![1; 10]), (1, vec![2; 10]), (2, vec![3; 4])]
        );
        let (fake, delay) = s.into_inner();
        // two lamp polls + one start retry
        assert_eq!(delay.0, POLL * 3);
        // three gamma tables were sent, each 257 bytes, red first
        let tables: Vec<_> = fake.log.iter().filter(|w| w.len() == 257).collect();
        assert_eq!(tables.len(), 3);
        assert_eq!(tables[0][0], b'r');
        // settings block went out with the computed lines-per-block (32 minimum)
        let block = fake.log.iter().find(|w| w.len() == 64).unwrap();
        assert_eq!(block[0x1C], 32);
        assert!(!fake.cancelled);
    }

    #[test]
    fn cancel_sends_can_and_stops() {
        let fake = Fake {
            blocks: vec![vec![0; 8]; 3],
            ..Default::default()
        };
        let mut s = Session::new(fake, CountDelay::default());
        let mut seen = 0;
        let done = s
            .scan_pass(&settings(), 1.0, |_, _| {
                seen += 1;
                BlockFlow::Cancel
            })
            .unwrap();
        assert!(!done);
        assert_eq!(seen, 1);
        assert!(s.into_inner().0.cancelled);
    }

    #[test]
    fn block_error_flag_aborts() {
        let fake = Fake {
            blocks: vec![vec![0; 12]; 2],
            block_flags: vec![0, 0x40],
            ..Default::default()
        };
        let mut s = Session::new(fake, CountDelay::default());
        let err = s
            .scan_pass(&settings(), 1.0, |_, _| BlockFlow::Continue)
            .unwrap_err();
        assert!(matches!(
            err,
            Error::BlockError {
                index: 1,
                flag: 0x40
            }
        ));
    }

    #[test]
    fn infrared_pass_is_an_ordinary_pass_with_source_3() {
        let mut st = settings();
        st.source = Source::TpuInfrared;
        let fake = Fake {
            blocks: vec![vec![7; 24]],
            ..Default::default()
        };
        let mut s = Session::new(fake, CountDelay::default());
        assert!(s.scan_pass(&st, 1.0, |_, _| BlockFlow::Continue).unwrap());
        let fake = s.into_inner().0;
        let block = fake.log.iter().find(|w| w.len() == 64).unwrap();
        assert_eq!((block[0x1A], block[0x26]), (3, 2));
        // nothing beyond the normal command set was sent
        assert!(!fake.log.iter().any(|w| w.as_slice() == [FS, b'S']));
    }

    #[test]
    fn idle_packets_fail_status_probe_but_remain_valid_pixels() {
        let bytes = crate::replies::IDLE_PACKET.repeat(6);
        let fake = Fake {
            idle: true,
            blocks: vec![bytes.clone()],
            ..Default::default()
        };
        let mut session = Session::new(fake, CountDelay::default());
        assert!(matches!(session.device_status(), Err(Error::Transport(_))));
        session.transport_mut().idle = false;
        assert!(
            session
                .scan_pass(&settings(), 1.0, |_, d| {
                    assert_eq!(d, bytes);
                    BlockFlow::Continue
                })
                .unwrap()
        );
    }

    #[test]
    fn gt_x980_full_sized_final_block() {
        // [HW] FS G fields from the 1200 PPI film scan, 2026-12-23 (spec §2 step 11).
        let start = StartReply {
            not_ready: false,
            block_bytes: 47_616,
            block_count: 68,
            last_block_bytes: 47_616,
        };
        let scan = ScanSettings {
            width: 744,
            height: 736,
            depth: 16,
            x_dpi: 1200,
            y_dpi: 1200,
            ..settings()
        };
        let mut fake = Fake {
            blocks: (0..69u8).map(|i| vec![i; 47_616]).collect(),
            ..Default::default()
        };
        fake.push_next_block();
        let mut session = Session::new(fake, CountDelay::default());
        let mut received = 0;
        let done = session
            .read_blocks(&start, scan.payload_bytes().unwrap(), |i, data| {
                assert_eq!(data.len(), 47_616);
                assert_eq!(data[0], i as u8);
                received += data.len();
                BlockFlow::Continue
            })
            .unwrap();
        assert!(done);
        assert_eq!(received, 3_285_504);
        let (fake, _) = session.into_inner();
        assert_eq!(fake.log, vec![vec![ACK]; 69]);
        assert!(fake.out.is_empty());
    }

    #[test]
    fn oversized_final_block_is_rejected_even_when_total_matches() {
        let start = StartReply {
            not_ready: false,
            block_bytes: 11,
            block_count: 1,
            last_block_bytes: 13,
        };
        let mut fake = Fake {
            blocks: vec![vec![0; 11]],
            ..Default::default()
        };
        fake.push_next_block();
        let mut session = Session::new(fake, CountDelay::default());
        let result = session.read_blocks(&start, 24, |_, _| panic!("unexpected data"));
        assert!(matches!(result, Err(Error::InvalidTransfer { .. })));
        assert!(session.transport_mut().cancelled);
    }

    #[test]
    fn invalid_totals_cancel_without_delivering_pixels() {
        for n in [12, 25] {
            let fake = Fake {
                blocks: vec![vec![0; n]],
                ..Default::default()
            };
            let mut session = Session::new(fake, CountDelay::default());
            let err = session.scan_pass(&settings(), 1.0, |_, _| panic!("unexpected data"));
            assert!(matches!(err, Err(Error::InvalidTransfer { .. })));
            assert!(session.transport_mut().cancelled);
            assert!(session.device_status().is_ok());
        }
    }

    #[test]
    fn impossible_sizes_are_rejected_without_allocation() {
        let mut st = settings();
        st.width = u32::MAX;
        st.height = u32::MAX;
        assert!(st.payload_bytes().is_err());
        for (bytes, count, last) in [(0, u32::MAX, 24), (u32::MAX, u32::MAX, u32::MAX), (0, 0, 0)] {
            let start = StartReply {
                not_ready: false,
                block_bytes: bytes,
                block_count: count,
                last_block_bytes: last,
            };
            let mut session = Session::new(Fake::default(), CountDelay::default());
            assert!(matches!(
                session.read_blocks(&start, 24, |_, _| panic!()),
                Err(Error::InvalidTransfer { .. })
            ));
        }
    }

    #[test]
    fn deadlines_count_usb_time_for_lamp_ready_and_start() {
        struct Clock(std::time::Instant, Rc<Cell<Duration>>);
        impl Delay for Clock {
            fn now(&self) -> std::time::Instant {
                self.0 + self.1.get()
            }
            fn sleep(&mut self, d: Duration) {
                self.1.set(self.1.get() + d);
            }
        }
        for stage in 0..3 {
            let time = Rc::new(Cell::new(Duration::ZERO));
            let fake = Fake {
                elapsed: Some(time.clone()),
                lamp_busy_polls: 1,
                start_not_ready: 2,
                blocks: vec![vec![1; 24]],
                ..Default::default()
            };
            let mut session = Session::new(fake, Clock(std::time::Instant::now(), time.clone()));
            let result = match stage {
                0 => session.wait_lamp(),
                1 => session.wait_ready(),
                _ => session.start().map(|_| ()),
            };
            assert!(matches!(result, Err(Error::Timeout(_))));
            if stage == 2 {
                assert!(session.transport_mut().cancelled);
            }
        }
    }

    #[test]
    fn lamp_wait_times_out() {
        let fake = Fake {
            lamp_busy_polls: u32::MAX,
            ..Default::default()
        };
        let mut s = Session::new(fake, CountDelay::default());
        assert!(matches!(s.wait_lamp(), Err(Error::Timeout(_))));
    }
    #[test]
    fn cancel_during_warm_up_sends_no_scan_commands() {
        let fake = Fake {
            lamp_busy_polls: 5,
            blocks: vec![vec![0; 12]; 2],
            ..Default::default()
        };
        let mut s = Session::new(fake, CountDelay::default());
        let mut polls = 0;
        let done = s
            .scan_pass_cancellable(
                &settings(),
                1.0,
                || {
                    polls += 1;
                    polls > 2
                },
                |_, _| BlockFlow::Continue,
            )
            .unwrap();
        assert!(!done);
        let fake = s.into_inner().0;
        // only status queries went out: no init, settings, start or CAN
        assert!(fake.log.iter().all(|w| w.as_slice() == [FS, b'F']));
        assert!(!fake.cancelled);
    }

    #[test]
    fn cancel_during_calibration_waits_for_ready_then_cancels_after_first_block() {
        let started = Rc::new(Cell::new(false));
        let fake = Fake {
            start_not_ready: 3,
            blocks: vec![vec![0; 8]; 3],
            on_start: Some(started.clone()),
            ..Default::default()
        };
        let mut s = Session::new(fake, CountDelay::default());
        // The user presses Cancel as soon as the scan has been started (`FS G` sent).
        let done = s
            .scan_pass_cancellable(
                &settings(),
                1.0,
                || started.get(),
                |_, _| BlockFlow::Continue,
            )
            .unwrap();
        assert!(!done);
        let (fake, delay) = s.into_inner();
        // polling ran on to ready (3 retries) instead of sending CAN mid-calibration
        assert_eq!(delay.0, POLL * 3);
        let fs_g = |w: &Vec<u8>| w.as_slice() == [FS, b'G'];
        assert_eq!(fake.log.iter().filter(|w| fs_g(w)).count(), 4);
        let can_at = fake.log.iter().position(|w| w.as_slice() == [CAN]).unwrap();
        assert!(can_at > fake.log.iter().rposition(fs_g).unwrap());
        // exactly one block was read, then CAN and its ACK (spec §2 step 12)
        assert_eq!(fake.next_block, 1);
        assert!(fake.cancelled);
        assert!(fake.out.is_empty());
    }
}
