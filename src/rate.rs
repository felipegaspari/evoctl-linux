//! Sample rate and quantum. PipeWire owns the audio clock, so they are set there, not over USB.

use std::io;
use std::process::Command;
use std::sync::{Arc, Mutex};

use crate::device::DeviceSpec;

pub const RATES: [u32; 4] = [44100, 48000, 88200, 96000];
pub const QUANTUMS: [u32; 7] = [32, 64, 128, 256, 512, 1024, 2048];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rate {
    /// `None`: PipeWire picks it.
    pub forced: Option<u32>,
    /// `None`: no audio open on the device.
    pub running: Option<u32>,
    /// `None`: PipeWire picks it.
    pub quantum: Option<u32>,
}

pub fn label(rate: u32) -> String {
    format!("{} kHz", f64::from(rate) / 1000.0)
}

#[derive(Clone)]
pub enum Clock {
    PipeWire,
    /// Forced (rate, quantum), for `--demo` and tests.
    Memory(Arc<Mutex<(Option<u32>, Option<u32>)>>),
    /// Simulates a system without PipeWire, for tests.
    Unavailable,
}

impl Clock {
    pub fn memory() -> Self {
        Self::Memory(Arc::default())
    }

    pub fn get(&self, spec: &DeviceSpec) -> io::Result<Rate> {
        match self {
            Self::PipeWire => {
                let out = metadata(&[])?;
                Ok(Rate {
                    forced: parse_key(&out, "clock.force-rate").filter(|r| *r > 0),
                    running: running(spec),
                    quantum: parse_key(&out, "clock.force-quantum").filter(|q| *q > 0),
                })
            }
            Self::Memory(state) => {
                let (forced, quantum) = *state.lock().unwrap();
                Ok(Rate {
                    forced,
                    running: Some(forced.unwrap_or(48000)),
                    quantum,
                })
            }
            Self::Unavailable => Err(io::Error::other("PipeWire is not running")),
        }
    }

    /// Lasts until PipeWire restarts.
    pub fn set(&self, rate: Option<u32>) -> io::Result<()> {
        match self {
            Self::PipeWire => {
                metadata(&["clock.force-rate", &rate.unwrap_or(0).to_string()]).map(drop)
            }
            Self::Memory(state) => {
                state.lock().unwrap().0 = rate;
                Ok(())
            }
            Self::Unavailable => Err(io::Error::other("PipeWire is not running")),
        }
    }

    /// Lasts until PipeWire restarts.
    pub fn set_quantum(&self, quantum: Option<u32>) -> io::Result<()> {
        match self {
            Self::PipeWire => {
                metadata(&["clock.force-quantum", &quantum.unwrap_or(0).to_string()]).map(drop)
            }
            Self::Memory(state) => {
                state.lock().unwrap().1 = quantum;
                Ok(())
            }
            Self::Unavailable => Err(io::Error::other("PipeWire is not running")),
        }
    }
}

fn metadata(args: &[&str]) -> io::Result<String> {
    let out = Command::new("pw-metadata")
        .args(["-n", "settings", "0"])
        .args(args)
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other("PipeWire is not running"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into())
}

/// From `update: id:0 key:'clock.force-rate' value:'96000' type:''`.
fn parse_key(out: &str, key: &str) -> Option<u32> {
    let needle = format!("'{key}'");
    let line = out.lines().find(|l| l.contains(&needle))?;
    let value = line.split("value:'").nth(1)?;
    value.split('\'').next()?.parse().ok()
}

fn running(spec: &DeviceSpec) -> Option<u32> {
    let card = spec.display_name.replace(' ', "");
    let path = format!("/proc/asound/{card}/pcm0p/sub0/hw_params");
    let params = std::fs::read_to_string(path).ok()?;
    let line = params.lines().find_map(|l| l.strip_prefix("rate: "))?;
    line.split_whitespace().next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::EVO8;

    #[test]
    fn reads_pipewire_output() {
        let out = "Found \"settings\" metadata 31\n\
                   update: id:0 key:'clock.force-rate' value:'96000' type:''\n\
                   update: id:0 key:'clock.force-quantum' value:'256' type:''\n";
        assert_eq!(parse_key(out, "clock.force-rate"), Some(96000));
        assert_eq!(parse_key(out, "clock.force-quantum"), Some(256));
        assert_eq!(parse_key("nothing", "clock.force-rate"), None);
        assert_eq!(label(44100), "44.1 kHz");
        assert_eq!(label(96000), "96 kHz");
    }

    #[test]
    fn memory_clock() {
        let clock = Clock::memory();
        clock.set(Some(88200)).unwrap();
        clock.set_quantum(Some(128)).unwrap();
        let rate = clock.get(&EVO8).unwrap();
        assert_eq!(rate.forced, Some(88200));
        assert_eq!(rate.quantum, Some(128));
        clock.set(None).unwrap();
        clock.set_quantum(None).unwrap();
        let rate = clock.get(&EVO8).unwrap();
        assert_eq!(rate.running, Some(48000));
        assert_eq!(rate.quantum, None);
    }

    #[test]
    fn unavailable_clock_errors() {
        assert!(Clock::Unavailable.get(&EVO8).is_err());
        assert!(Clock::Unavailable.set(Some(48000)).is_err());
        assert!(Clock::Unavailable.set_quantum(Some(256)).is_err());
    }
}
