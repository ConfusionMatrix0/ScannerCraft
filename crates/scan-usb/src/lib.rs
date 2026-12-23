//! USB transport for [`scan_proto`] over `nusb`.
//!
//! Platform notes (see `research/README.md`):
//! - **Linux:** works directly; a udev rule grants non-root access. Any kernel driver on
//!   the interface is detached.
//! - **macOS:** works directly [I: check that Image Capture does not hold the device].
//! - **Windows:** the scanner normally sits on the still-image driver (`usbscan.sys`) that
//!   Epson's driver package installs. [`UsbTransport::open_first`] uses it directly
//!   (module `usbscan`), so no driver change is needed. If the device has been rebound to
//!   WinUSB instead, the `nusb` path is used.

pub mod discovery;

use std::io::{Read, Write};
use std::time::Duration;

use log::debug;
use nusb::descriptors::TransferType;
use nusb::io::{EndpointRead, EndpointWrite};
use nusb::transfer::{Bulk, Direction, In, Out};
use nusb::{DeviceInfo, MaybeFuture};
use scan_proto::{EPSON_VID, GT_X980_PID, Transport};

#[cfg(windows)]
pub mod usbscan;

/// Bulk-transfer buffer size. Data blocks are up to 16 MB; reads are chunked.
const TRANSFER_SIZE: usize = 256 * 1024;
/// Per-transfer timeout. Long waits (warm-up, start) are handled by protocol polling.
const IO_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("USB: {0}")]
    Usb(#[from] nusb::Error),
    #[error("no scanner found (USB {EPSON_VID:04x}:{GT_X980_PID:04x})")]
    NotFound,
    #[error("USB configuration: {0}")]
    Config(String),
    #[error("no bulk {0} endpoint on interface {1}")]
    NoEndpoint(&'static str, u8),
    #[error("still-image driver: {0}")]
    StillImage(std::io::Error),
    #[error("scanner: {0}")]
    Scanner(#[from] scan_proto::Error),
    #[error("scanner did not recover after a cancelled transfer: {0}")]
    NotRecovered(scan_proto::Error),
    #[error(
        "the scanner is in use by another program or is not answering ({0}). Close Epson \
         Scan, other scanning software or any other ScannerCraft window, then try again"
    )]
    InUse(String),
}

/// Windows error codes for a device another program has open (the still-image driver
/// opens the scanner exclusively): ERROR_ACCESS_DENIED and ERROR_SHARING_VIOLATION.
#[cfg(windows)]
fn held_by_another_program(e: &std::io::Error) -> bool {
    matches!(e.raw_os_error(), Some(5 | 32))
}

/// An open scanner session over [`UsbTransport`].
pub type Scanner = scan_proto::Session<UsbTransport, scan_proto::StdDelay>;

/// Short time-outs for the first status query: a scanner stuck in an abandoned transfer
/// neither answers nor accepts commands.
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
/// How long to keep asking for status when the scanner does not answer at once (an
/// abandoned transfer, or a scanner left busy by another program). The head may first
/// return home [I: whether the scanner answers status during the return is not
/// established; on 2026-11-21 a scan right after a cancel answered within seconds].
/// After this the open fails with [`Error::InUse`] instead of waiting on.
const RECOVERY_LIMIT: Duration = Duration::from_secs(30);

/// Open the first scanner and make sure it is ready for commands, recovering from a pass
/// that was abandoned earlier (protocol spec §6.2 recovery rule):
/// 1. status query with short time-outs; if it answers, done;
/// 2. otherwise discard the pending data, send `CAN`, discard the reply;
/// 3. with normal time-outs, ask for status until it answers (up to two minutes), then
///    wait until the extended status no longer reports busy, so a carriage still
///    returning home is waited for rather than treated as a failure.
pub fn open_scanner() -> Result<Scanner, Error> {
    connect(UsbTransport::open_first()?)
}

fn connect(usb: UsbTransport) -> Result<Scanner, Error> {
    let mut s = scan_proto::Session::new(usb, scan_proto::StdDelay);
    s.transport_mut().set_read_timeout(PROBE_TIMEOUT);
    s.transport_mut().set_write_timeout(PROBE_TIMEOUT);
    let probe = s.device_status();
    s.transport_mut().set_read_timeout(IO_TIMEOUT);
    s.transport_mut().set_write_timeout(IO_TIMEOUT);
    if probe.is_ok() {
        return Ok(s);
    }
    log::warn!("scanner busy with an old transfer; recovering");
    let started = std::time::Instant::now();
    let quiet = Duration::from_millis(1500);
    let n = s.transport_mut().drain(quiet);
    debug!("recovery: discarded {n} bytes before CAN");
    s.transport_mut()
        .write_all(&[scan_proto::bytes::CAN])
        .map_err(|e| Error::NotRecovered(e.into()))?;
    let n = s.transport_mut().drain(quiet);
    debug!("recovery: {n} bytes after CAN");
    let mut last = None;
    while started.elapsed() < RECOVERY_LIMIT {
        match s.device_status() {
            Ok(_) => {
                s.wait_ready().map_err(Error::NotRecovered)?;
                log::info!("scanner recovered after {:.1?}", started.elapsed());
                return Ok(s);
            }
            Err(e) => {
                debug!("recovery: status not yet available ({e})");
                last = Some(e);
                std::thread::sleep(Duration::from_secs(1));
                // a late reply to the failed query must not be taken for the next one
                s.transport_mut().drain(quiet);
            }
        }
    }
    Err(Error::InUse(format!(
        "no answer for {} s{}",
        RECOVERY_LIMIT.as_secs(),
        last.map(|e| format!(": {e}")).unwrap_or_default()
    )))
}

/// A scanner seen on the bus.
#[derive(Debug, Clone)]
pub struct Found {
    pub info: DeviceInfo,
}

impl Found {
    pub fn describe(&self) -> String {
        format!(
            "{:04x}:{:04x} bus {} addr {} {}",
            self.info.vendor_id(),
            self.info.product_id(),
            self.info.bus_id(),
            self.info.device_address(),
            self.info.product_string().unwrap_or("(no product string)"),
        )
    }
}

/// List attached GT-X980 scanners.
pub fn find_scanners() -> Result<Vec<Found>, Error> {
    Ok(nusb::list_devices()
        .wait()?
        .filter(|d| d.vendor_id() == EPSON_VID && d.product_id() == GT_X980_PID)
        .map(|info| Found { info })
        .collect())
}

/// An open scanner, over whichever driver the device is bound to.
pub struct UsbTransport {
    inner: Inner,
    /// Held while open, so other ScannerCraft processes keep off the scanner.
    _lock: std::fs::File,
}

/// How long a second ScannerCraft process waits for the scanner before giving up.
const LOCK_WAIT: Duration = Duration::from_secs(10);

/// Take the lock that keeps two ScannerCraft processes (the app, the command-line tool,
/// a second window) from using the scanner at once. The still-image driver does not
/// stop a second program from opening the device, and two programs' commands then
/// corrupt each other's transfers [HW, 2026-11-21: a second process's command made a
/// running prescan fail with a transport time-out]. Other programs (such as
/// Epson Scan) do not see this lock.
fn lock_scanner() -> Result<std::fs::File, Error> {
    let path = std::env::temp_dir().join("scannercraft-gt-x980.lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| Error::InUse(format!("lock file {}: {e}", path.display())))?;
    let started = std::time::Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if started.elapsed() < LOCK_WAIT => {
                std::thread::sleep(Duration::from_millis(250));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(Error::InUse(
                    "another ScannerCraft window or command is using it".into(),
                ));
            }
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(Error::InUse(format!("lock file {}: {e}", path.display())));
            }
        }
    }
}

enum Inner {
    /// `nusb`: the claimed interface's bulk-out and bulk-in pipes.
    Nusb {
        writer: EndpointWrite<Bulk>,
        reader: EndpointRead<Bulk>,
        read_timeout: Duration,
    },
    /// Windows still-image driver.
    #[cfg(windows)]
    StillImage(usbscan::StiTransport),
}

impl UsbTransport {
    /// Open the first attached GT-X980. On Windows the still-image driver is tried first
    /// (the normal installation), then WinUSB through `nusb`.
    pub fn open_first() -> Result<Self, Error> {
        let lock = lock_scanner()?;
        #[cfg(windows)]
        {
            match usbscan::StiTransport::open_first() {
                Ok(t) => {
                    log::info!("scanner on the still-image driver: {}", t.path());
                    return Ok(Self {
                        inner: Inner::StillImage(t),
                        _lock: lock,
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    debug!("still-image driver: {e}; trying WinUSB");
                }
                Err(e) if held_by_another_program(&e) => return Err(Error::InUse(e.to_string())),
                Err(e) => return Err(Error::StillImage(e)),
            }
        }
        let found = find_scanners()?.into_iter().next().ok_or(Error::NotFound)?;
        Self::open_locked(&found, lock)
    }

    /// Short name of the driver path in use.
    pub fn driver(&self) -> &'static str {
        match &self.inner {
            Inner::Nusb { .. } => "nusb",
            #[cfg(windows)]
            Inner::StillImage(_) => "still-image (usbscan)",
        }
    }

    /// Open through `nusb` (Linux, macOS, or Windows with WinUSB).
    pub fn open(found: &Found) -> Result<Self, Error> {
        Self::open_locked(found, lock_scanner()?)
    }

    fn open_locked(found: &Found, lock: std::fs::File) -> Result<Self, Error> {
        if (found.info.vendor_id(), found.info.product_id()) != (EPSON_VID, GT_X980_PID) {
            return Err(Error::Config(
                "no acquisition backend for this USB device".into(),
            ));
        }
        let device = found.info.open().wait()?;
        // On macOS, IOKit leaves vendor-specific USB devices unconfigured (configuration 0)
        // when no kernel driver claims them, so `active_configuration()` fails until we
        // explicitly select the first configuration.
        let cfg = match device.active_configuration() {
            Ok(c) => c,
            Err(_) => {
                let first = device
                    .configurations()
                    .next()
                    .ok_or_else(|| Error::Config("device has no USB configurations".into()))?;
                let val = first.configuration_value();
                debug!("device not configured; selecting USB configuration {val}");
                device
                    .set_configuration(val)
                    .wait()
                    .map_err(|e| Error::Config(e.to_string()))?;
                device
                    .active_configuration()
                    .map_err(|e| Error::Config(e.to_string()))?
            }
        };
        // The scanner exposes one vendor-specific interface with one bulk pipe each way.
        let iface_desc = cfg
            .interface_alt_settings()
            .next()
            .ok_or(Error::NoEndpoint("any", 0))?;
        let number = iface_desc.interface_number();
        let (mut ep_in, mut ep_out) = (None, None);
        for ep in iface_desc.endpoints() {
            if ep.transfer_type() != TransferType::Bulk {
                continue;
            }
            match ep.direction() {
                Direction::In => ep_in = ep_in.or(Some(ep.address())),
                Direction::Out => ep_out = ep_out.or(Some(ep.address())),
            }
        }
        let ep_in = ep_in.ok_or(Error::NoEndpoint("in", number))?;
        let ep_out = ep_out.ok_or(Error::NoEndpoint("out", number))?;
        debug!("interface {number}: bulk in {ep_in:#04x}, out {ep_out:#04x}");

        let iface = device.detach_and_claim_interface(number).wait()?;
        let writer = iface
            .endpoint::<Bulk, Out>(ep_out)?
            .writer(TRANSFER_SIZE)
            .with_write_timeout(IO_TIMEOUT);
        let reader = iface
            .endpoint::<Bulk, In>(ep_in)?
            .reader(TRANSFER_SIZE)
            .with_read_timeout(IO_TIMEOUT);
        Ok(Self {
            inner: Inner::Nusb {
                writer,
                reader,
                read_timeout: IO_TIMEOUT,
            },
            _lock: lock,
        })
    }

    /// Change the per-transfer read timeout (default 30 s; whole seconds on the
    /// still-image driver).
    pub fn set_read_timeout(&mut self, timeout: Duration) {
        match &mut self.inner {
            Inner::Nusb {
                reader,
                read_timeout,
                ..
            } => {
                *read_timeout = timeout;
                reader.set_read_timeout(timeout);
            }
            #[cfg(windows)]
            Inner::StillImage(t) => t.set_read_timeout(timeout),
        }
    }

    /// Change the per-transfer write timeout (default 30 s; whole seconds on the
    /// still-image driver).
    pub fn set_write_timeout(&mut self, timeout: Duration) {
        match &mut self.inner {
            Inner::Nusb { writer, .. } => writer.set_write_timeout(timeout),
            #[cfg(windows)]
            Inner::StillImage(t) => t.set_write_timeout(timeout),
        }
    }

    /// Read and discard whatever the scanner still sends, until nothing arrives for
    /// `quiet`. Returns the number of bytes discarded. Used to recover after an abandoned
    /// transfer (protocol spec Q6).
    pub fn drain(&mut self, quiet: Duration) -> usize {
        match &mut self.inner {
            Inner::Nusb {
                reader,
                read_timeout,
                ..
            } => {
                let prev = *read_timeout;
                reader.set_read_timeout(quiet);
                let deadline = std::time::Instant::now() + Duration::from_secs(60);
                let mut buf = vec![0u8; TRANSFER_SIZE];
                let mut total = 0;
                while std::time::Instant::now() < deadline {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => total += n,
                    }
                }
                reader.set_read_timeout(prev);
                total
            }
            #[cfg(windows)]
            Inner::StillImage(t) => t.drain(quiet),
        }
    }
}

impl Transport for UsbTransport {
    fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
        match &mut self.inner {
            Inner::Nusb { writer, .. } => {
                writer.write_all(data)?;
                writer.flush()
            }
            #[cfg(windows)]
            Inner::StillImage(t) => t.write_all(data),
        }
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> std::io::Result<()> {
        match &mut self.inner {
            Inner::Nusb { reader, .. } => reader.read_exact(buf),
            #[cfg(windows)]
            Inner::StillImage(t) => Transport::read_exact(t, buf),
        }
    }
}
