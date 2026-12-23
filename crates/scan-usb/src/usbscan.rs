//! Windows transport over the still-image USB driver (`usbscan.sys`), the driver Epson's
//! own driver package binds to the GT-X980. Using it means no driver change: this app,
//! Epson's software and Windows' scanning tools can all use the scanner in turn.
//!
//! Behaviour (`research/vendor-sdks.md` §1, `research/README.md` platform
//! notes):
//! - Find the device through the image-device interface class with SetupAPI; the
//!   interface path contains `vid_04b8&pid_0151`.
//! - Open it with `CreateFileW`. `WriteFile` goes to the bulk-out pipe and `ReadFile`
//!   reads from the bulk-in pipe.
//! - Time-outs are set with `IOCTL_SET_TIMEOUT` (seconds); the device descriptor is read
//!   with `IOCTL_GET_DEVICE_DESCRIPTOR` to confirm VID and PID.
//!
//! This is the only module in the workspace that may use `unsafe`: Win32 calls need it.
//! Each call site states why it is sound.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::io;
use std::time::Duration;

use log::debug;
use scan_proto::{EPSON_VID, GT_X980_PID, Transport};
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces,
    SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, OPEN_EXISTING, ReadFile, WriteFile,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::core::GUID;

/// Image-device interface class (`GUID_DEVINTERFACE_IMAGE`).
const GUID_DEVINTERFACE_IMAGE: GUID = GUID {
    data1: 0x6bdd_1fc6,
    data2: 0x810f,
    data3: 0x11d0,
    data4: [0xbe, 0xc7, 0x08, 0x00, 0x2b, 0xe2, 0x09, 0x2f],
};

/// usbscan control codes: `CTL_CODE(0x8000, 0x800 + n, METHOD_BUFFERED, FILE_ANY_ACCESS)`.
const fn usbscan_ioctl(n: u32) -> u32 {
    0x8000_0000 | ((0x800 + n) << 2)
}
const IOCTL_GET_DEVICE_DESCRIPTOR: u32 = usbscan_ioctl(6); // 0x80002018
const IOCTL_SET_TIMEOUT: u32 = usbscan_ioctl(11); // 0x8000202C

struct DeviceDescriptor {
    vendor_id: u16,
    product_id: u16,
    bcd_device: u16,
    language_id: u16,
}

#[repr(C)]
struct UsbscanTimeout {
    read: u32,
    write: u32,
    event: u32,
}

/// Same chunking as the `nusb` transport: reads ask for up to 256 KiB (a multiple of the
/// bulk packet size) and complete early on a short packet.
const CHUNK: usize = 256 * 1024;
const DEFAULT_TIMEOUT_S: u32 = 30;
/// What the GT-X980 returns for a bulk-in read with nothing pending [HW].
use scan_proto::replies::IDLE_PACKET;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Device-interface paths of attached GT-X980 scanners bound to the still-image driver.
pub fn find_paths() -> Vec<String> {
    image_paths()
        .into_iter()
        .filter(|p| crate::discovery::usb_id(p) == Some((EPSON_VID, GT_X980_PID)))
        .collect()
}

/// Enumerate image interfaces without opening them.
pub(crate) fn image_paths() -> Vec<String> {
    let mut out = Vec::new();
    // SAFETY: valid GUID pointer; null enumerator and window; the returned set is
    // destroyed below on every path.
    let set = unsafe {
        SetupDiGetClassDevsW(
            &GUID_DEVINTERFACE_IMAGE,
            std::ptr::null(),
            std::ptr::null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    };
    if set == INVALID_HANDLE_VALUE as isize || set == 0 {
        return out;
    }
    for index in 0.. {
        let mut data = SP_DEVICE_INTERFACE_DATA {
            cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: `set` is a live device-info set; `data` is a correctly sized out struct.
        let ok = unsafe {
            SetupDiEnumDeviceInterfaces(
                set,
                std::ptr::null(),
                &GUID_DEVINTERFACE_IMAGE,
                index,
                &mut data,
            )
        };
        if ok == 0 {
            break;
        }
        // First call: ask for the size of the detail record.
        let mut size = 0u32;
        // SAFETY: a null buffer with size 0 is the documented way to query the size.
        unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                set,
                &data,
                std::ptr::null_mut(),
                0,
                &mut size,
                std::ptr::null_mut(),
            )
        };
        if size < 8 {
            continue;
        }
        // u32-aligned buffer of `size` bytes holding SP_DEVICE_INTERFACE_DETAIL_DATA_W.
        let mut buf = vec![0u32; (size as usize).div_ceil(4)];
        let detail = buf.as_mut_ptr().cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
        // SAFETY: `buf` is at least `size` bytes and 4-byte aligned, enough for the
        // record's header; cbSize is the fixed header size the API expects.
        unsafe {
            (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
        }
        // SAFETY: as above; the API writes at most `size` bytes.
        let ok = unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                set,
                &data,
                detail,
                size,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            continue;
        }
        // The path is a NUL-terminated UTF-16 string after the 4-byte cbSize field.
        let words: &[u16] = {
            let bytes = &buf[1..];
            // SAFETY: reinterpreting initialised u32 storage as u16 of twice the length.
            unsafe { std::slice::from_raw_parts(bytes.as_ptr().cast::<u16>(), bytes.len() * 2) }
        };
        let end = words.iter().position(|&c| c == 0).unwrap_or(words.len());
        let path = String::from_utf16_lossy(&words[..end]);
        out.push(path);
    }
    // SAFETY: `set` came from SetupDiGetClassDevsW and is destroyed once.
    unsafe { SetupDiDestroyDeviceInfoList(set) };
    out
}

/// An open scanner on the still-image driver.
pub struct StiTransport {
    handle: HANDLE,
    path: String,
    buf: Vec<u8>,
    start: usize,
    end: usize,
    read_timeout: u32,
    write_timeout: u32,
}

// SAFETY: the handle is owned exclusively by this value and only used through `&mut self`;
// Win32 file handles may be used from any thread.
unsafe impl Send for StiTransport {}

impl StiTransport {
    /// Open the first attached GT-X980 on the still-image driver.
    pub fn open_first() -> io::Result<Self> {
        let path = find_paths().into_iter().next().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "no GT-X980 on the still-image driver",
            )
        })?;
        Self::open(&path)
    }

    pub fn open(path: &str) -> io::Result<Self> {
        let w = wide(path);
        // SAFETY: `w` is a NUL-terminated UTF-16 path; null security attributes and
        // template are allowed. The handle is closed in Drop.
        let handle = unsafe {
            CreateFileW(
                w.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut t = Self {
            handle,
            path: path.to_owned(),
            buf: vec![0; CHUNK],
            start: 0,
            end: 0,
            read_timeout: DEFAULT_TIMEOUT_S,
            write_timeout: DEFAULT_TIMEOUT_S,
        };
        let d = t.device_descriptor()?;
        if (d.vendor_id, d.product_id) != (EPSON_VID, GT_X980_PID) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "{path}: device {:04x}:{:04x} is not a GT-X980",
                    d.vendor_id, d.product_id
                ),
            ));
        }
        t.set_timeouts(DEFAULT_TIMEOUT_S, DEFAULT_TIMEOUT_S)?;
        // No flush here: a bulk-in read with no command pending makes the GT-X980 send
        // `02 12 01 00` [HW], so reading "just in case" would itself put replies out of
        // step. Recovery from a stuck transfer is the caller's (status query, then
        // drain + CAN; protocol spec §2.3).
        debug!(
            "opened {path} on the still-image driver (bcdDevice {:04x}, language {:04x})",
            d.bcd_device, d.language_id
        );
        Ok(t)
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    fn ioctl(&self, code: u32, input: &[u8], output: &mut [u8]) -> io::Result<u32> {
        let mut returned = 0u32;
        let in_ptr = if input.is_empty() {
            std::ptr::null()
        } else {
            input.as_ptr().cast::<c_void>()
        };
        let out_ptr = if output.is_empty() {
            std::ptr::null_mut()
        } else {
            output.as_mut_ptr().cast::<c_void>()
        };
        // SAFETY: non-empty buffers are valid for their lengths; empty slices pass null;
        // synchronous call (no OVERLAPPED).
        let ok = unsafe {
            DeviceIoControl(
                self.handle,
                code,
                in_ptr,
                input.len() as u32,
                out_ptr,
                output.len() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(returned)
    }

    fn device_descriptor(&self) -> io::Result<DeviceDescriptor> {
        let mut out = [0u8; 8];
        let returned = self.ioctl(IOCTL_GET_DEVICE_DESCRIPTOR, &[], &mut out)?;
        if returned < 8 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("short USB device descriptor ({returned} < 8 bytes)"),
            ));
        }
        Ok(DeviceDescriptor {
            vendor_id: u16::from_le_bytes([out[0], out[1]]),
            product_id: u16::from_le_bytes([out[2], out[3]]),
            bcd_device: u16::from_le_bytes([out[4], out[5]]),
            language_id: u16::from_le_bytes([out[6], out[7]]),
        })
    }

    /// Read and write time-outs in whole seconds (the driver's unit; at least 1).
    fn set_timeouts(&mut self, read_s: u32, write_s: u32) -> io::Result<()> {
        let t = UsbscanTimeout {
            read: read_s.max(1),
            write: write_s.max(1),
            event: read_s.max(1),
        };
        let bytes: Vec<u8> = [t.read, t.write, t.event]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        self.ioctl(IOCTL_SET_TIMEOUT, &bytes, &mut [])?;
        self.read_timeout = t.read;
        self.write_timeout = t.write;
        Ok(())
    }

    /// Change the read time-out (rounded up to whole seconds).
    pub fn set_read_timeout(&mut self, timeout: Duration) {
        let s = timeout.as_secs_f64().ceil() as u32;
        if let Err(e) = self.set_timeouts(s, self.write_timeout) {
            debug!("set timeout: {e}");
        }
    }

    /// Change the write time-out (rounded up to whole seconds). A scanner stuck in an
    /// abandoned transfer does not accept commands, so a short write time-out lets the
    /// caller detect that quickly.
    pub fn set_write_timeout(&mut self, timeout: Duration) {
        let s = timeout.as_secs_f64().ceil() as u32;
        if let Err(e) = self.set_timeouts(self.read_timeout, s) {
            debug!("set timeout: {e}");
        }
    }

    /// One bulk-in read into the internal buffer. Returns the bytes received.
    fn fill(&mut self) -> io::Result<usize> {
        let mut n = 0u32;
        // SAFETY: `buf` is valid for CHUNK bytes; synchronous read.
        let ok = unsafe {
            ReadFile(
                self.handle,
                self.buf.as_mut_ptr(),
                CHUNK as u32,
                &mut n,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        self.start = 0;
        self.end = n as usize;
        Ok(n as usize)
    }

    /// Discard whatever the scanner still sends until nothing arrives for `quiet`.
    pub fn drain(&mut self, quiet: Duration) -> usize {
        let keep = self.read_timeout;
        self.set_read_timeout(quiet);
        let mut total = self.end - self.start;
        self.start = self.end;
        // On this driver a read with nothing pending does not time out: the scanner
        // answers it with the 4-byte idle packet `02 12 01 00` [HW]. That packet means
        // "nothing left", so stop there (and never loop for longer than a hard cap).
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while let Ok(n) = self.fill() {
            if n == 0 || self.buf[..n] == IDLE_PACKET {
                break;
            }
            total += n;
            debug!("drained {:02x?}", &self.buf[..n.min(32)]);
            self.start = self.end;
            if std::time::Instant::now() > deadline {
                log::warn!("drain: scanner still sending after 60 s; giving up");
                break;
            }
        }
        self.start = self.end;
        let _ = self.set_timeouts(keep, self.write_timeout);
        total
    }
}

impl Transport for StiTransport {
    fn write_all(&mut self, mut data: &[u8]) -> io::Result<()> {
        while !data.is_empty() {
            let len = data.len().min(CHUNK) as u32;
            let mut n = 0u32;
            // SAFETY: `data` is valid for `len` bytes; synchronous write.
            let ok = unsafe {
                WriteFile(
                    self.handle,
                    data.as_ptr(),
                    len,
                    &mut n,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "scanner accepted no data",
                ));
            }
            data = &data[n as usize..];
        }
        Ok(())
    }

    fn read_exact(&mut self, out: &mut [u8]) -> io::Result<()> {
        let mut got = 0;
        while got < out.len() {
            if self.start == self.end && self.fill()? == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "scanner sent no data",
                ));
            }
            let n = (self.end - self.start).min(out.len() - got);
            out[got..got + n].copy_from_slice(&self.buf[self.start..self.start + n]);
            self.start += n;
            got += n;
        }
        Ok(())
    }
}

impl Drop for StiTransport {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateFileW and is closed exactly once.
        unsafe { CloseHandle(self.handle) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_codes_match_the_driver() {
        assert_eq!(IOCTL_GET_DEVICE_DESCRIPTOR, 0x8000_2018);
        assert_eq!(IOCTL_SET_TIMEOUT, 0x8000_202C);
        assert_eq!(usbscan_ioctl(9), 0x8000_2024); // IOCTL_SEND_USB_REQUEST
    }

    #[test]
    fn enumeration_does_not_fail() {
        // Runs on any Windows machine; finds nothing when no scanner is attached.
        let _ = find_paths();
    }
}
