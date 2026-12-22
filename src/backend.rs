//! Where devices and files come from: the system, or an in-memory demo.

use std::io;

use crate::config::Store;
use crate::device::{self, DEVICES, DeviceSpec};
use crate::rate::Clock;
use crate::transport::{KmodTransport, MemTransport, Transport};

type Spec = &'static DeviceSpec;
type Detect = Box<dyn Fn() -> Vec<Spec> + Send>;
type Open = Box<dyn Fn(Spec) -> io::Result<Box<dyn Transport>> + Send>;

pub struct Backend {
    pub store: Store,
    pub detect: Detect,
    pub open: Open,
    pub clock: Clock,
}

impl Backend {
    pub fn system() -> io::Result<Self> {
        Ok(Self {
            store: Store::user()?,
            detect: Box::new(device::detect),
            open: Box::new(|spec| Ok(Box::new(KmodTransport::open(spec)?))),
            clock: Clock::PipeWire,
        })
    }

    /// One fake device, sharing `mem` across opens.
    pub fn memory(spec: Spec, mem: MemTransport, store: Store) -> Self {
        Self {
            store,
            detect: Box::new(move || vec![spec]),
            open: Box::new(move |_| Ok(Box::new(mem.clone()))),
            clock: Clock::memory(),
        }
    }

    /// Picks the device to use, or explains why there is none.
    pub fn resolve(&self, wanted: Option<Spec>) -> Result<Spec, Problem> {
        let found = (self.detect)();
        match (wanted, found.as_slice()) {
            (Some(s), _) if found.contains(&s) => Ok(s),
            (None, [s]) => Ok(s),
            (None, [_, _, ..]) => Err(Problem::Choose(found)),
            _ => {
                let mut candidates = DEVICES
                    .into_iter()
                    .filter(|s| wanted.is_none_or(|w| w == *s));
                Err(match candidates.find(|s| s.is_plugged()) {
                    Some(s) => Problem::NoModule(s),
                    None => Problem::NotPlugged(wanted),
                })
            }
        }
    }

    pub fn connect(&self, spec: Spec) -> Result<Box<dyn Transport>, Problem> {
        (self.open)(spec).map_err(|e| match e.kind() {
            io::ErrorKind::PermissionDenied => Problem::Permission(spec),
            _ => Problem::Other(describe(&e)),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Problem {
    NotPlugged(Option<Spec>),
    NoModule(Spec),
    Permission(Spec),
    Choose(Vec<Spec>),
    Other(String),
}

impl Problem {
    pub fn title(&self) -> String {
        match self {
            Self::NotPlugged(None) => "No EVO device found".into(),
            Self::NotPlugged(Some(s)) => format!("{} not found", s.display_name),
            Self::NoModule(_) => "Kernel module not loaded".into(),
            Self::Permission(s) => format!("No permission to open {}", s.dev_path),
            Self::Choose(_) => "Multiple devices found".into(),
            Self::Other(_) => "Cannot open the device".into(),
        }
    }

    pub fn hint(&self) -> String {
        match self {
            Self::NotPlugged(_) => "Connect it over USB.".into(),
            Self::NoModule(s) => format!(
                "{} is connected, but {} is missing. Install the module with: sudo ./kmod/install.sh",
                s.display_name, s.dev_path
            ),
            Self::Permission(_) => {
                "Install the udev rule with: sudo ./kmod/install.sh, then reconnect the device."
                    .into()
            }
            Self::Choose(found) => {
                let names: Vec<_> = found.iter().map(|s| s.name).collect();
                format!("Select one with --device: {}.", names.join(", "))
            }
            Self::Other(msg) => msg.clone(),
        }
    }
}

pub fn describe(e: &io::Error) -> String {
    match e.raw_os_error() {
        Some(libc::ENODEV) => "Device not connected (or USB device was removed).".into(),
        Some(libc::EPIPE) => "USB STALL: device rejected the command.".into(),
        Some(libc::EPROTO) => {
            "USB protocol error - try unplugging and replugging the device.".into()
        }
        Some(libc::ETIMEDOUT) => "USB timeout - try unplugging and replugging the device.".into(),
        _ => e.to_string(),
    }
}
