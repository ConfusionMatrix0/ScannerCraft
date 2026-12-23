//! Passive device discovery and explicit selection (multi-scanner spec §2).
use crate::{Error, Found, Scanner, UsbTransport};
use nusb::MaybeFuture;
use scanner_core::{GT_X980, Model, by_usb};

#[derive(Clone)]
enum Endpoint {
    #[cfg(windows)]
    StillImage(String),
    Usb(Box<Found>),
}

/// A particular device snapshot. Do not expose OS paths or USB serials in reports.
#[derive(Clone)]
pub struct Device {
    model: &'static Model,
    endpoint: Endpoint,
}

impl Device {
    pub fn model(&self) -> &'static Model {
        self.model
    }

    pub fn transport(&self) -> &'static str {
        match self.endpoint {
            #[cfg(windows)]
            Endpoint::StillImage(_) => "Windows imaging",
            Endpoint::Usb(_) => "USB",
        }
    }

    pub fn same_device(&self, other: &Self) -> bool {
        match (&self.endpoint, &other.endpoint) {
            #[cfg(windows)]
            (Endpoint::StillImage(a), Endpoint::StillImage(b)) => a.eq_ignore_ascii_case(b),
            (Endpoint::Usb(a), Endpoint::Usb(b)) => a.info.id() == b.info.id(),
            #[cfg(windows)]
            _ => false,
        }
    }

    /// Fail closed before opening an endpoint or sending even a status command.
    pub fn open_epson(&self) -> Result<Scanner, Error> {
        check_epson(self.model)?;
        let usb = match &self.endpoint {
            #[cfg(windows)]
            Endpoint::StillImage(path) => {
                let lock = crate::lock_scanner()?;
                let t = crate::usbscan::StiTransport::open(path).map_err(|e| {
                    if crate::held_by_another_program(&e) {
                        Error::InUse(e.to_string())
                    } else {
                        Error::StillImage(e)
                    }
                })?;
                UsbTransport {
                    inner: crate::Inner::StillImage(t),
                    _lock: lock,
                }
            }
            Endpoint::Usb(found) => UsbTransport::open(found)?,
        };
        crate::connect(usb)
    }
}

fn check_epson(model: &Model) -> Result<(), Error> {
    if !std::ptr::eq(model, &GT_X980) {
        return Err(Error::Config(format!(
            "{}: {}. No scanner commands sent.",
            model.name,
            model.status()
        )));
    }
    Ok(())
}

#[cfg(any(windows, test))]
pub(crate) fn usb_id(path: &str) -> Option<(u16, u16)> {
    let lower = path.to_ascii_lowercase();
    let hardware = lower.strip_prefix(r"\\?\usb#")?.split('#').next()?;
    let mut fields = hardware.split('&');
    let vid = fields.next()?.strip_prefix("vid_")?;
    let pid = fields.next()?.strip_prefix("pid_")?;
    if vid.len() != 4 || pid.len() != 4 {
        return None;
    }
    Some((
        u16::from_str_radix(vid, 16).ok()?,
        u16::from_str_radix(pid, 16).ok()?,
    ))
}

pub fn discover() -> Result<Vec<Device>, Error> {
    let mut devices = Vec::new();
    #[cfg(windows)]
    for path in crate::usbscan::image_paths() {
        if let Some(model) = usb_id(&path).and_then(|(v, p)| by_usb(v, p)) {
            devices.push(Device {
                model,
                endpoint: Endpoint::StillImage(path),
            });
        }
    }
    let usb = match nusb::list_devices().wait() {
        Ok(it) => it,
        Err(e) if !devices.is_empty() => {
            log::warn!("USB discovery failed: {e}");
            return Ok(devices);
        }
        Err(e) => return Err(e.into()),
    };
    for info in usb {
        let Some(model) = by_usb(info.vendor_id(), info.product_id()) else {
            continue;
        };
        // On Windows the imaging interface takes precedence over a duplicate
        // descriptor. Keep separate imaging paths for two units of one model.
        #[cfg(windows)]
        if devices
            .iter()
            .any(|d| d.model.key == model.key && matches!(d.endpoint, Endpoint::StillImage(_)))
        {
            continue;
        }
        devices.push(Device {
            model,
            endpoint: Endpoint::Usb(Box::new(Found { info })),
        });
    }
    Ok(devices)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_hardware_component_only() {
        assert_eq!(
            usb_id(r"\\?\usb#VID_04A9&PID_190D&MI_00#serial#guid"),
            Some((0x04a9, 0x190d))
        );
        assert_eq!(
            usb_id(r"\\?\usb#vid_04b8&pid_0151#id#guid"),
            Some((0x04b8, 0x0151))
        );
        assert_eq!(usb_id(r"\\?\usb#vid_04b8&pid_01510#id"), None);
        assert_eq!(usb_id(r"\\?\other#vid_04b8&pid_0151#id"), None);
    }
    #[test]
    fn no_other_model_receives_gt_x980_commands() {
        for model in scanner_core::MODELS {
            assert_eq!(check_epson(model).is_ok(), model.key == "gt-x980");
        }
    }
}
