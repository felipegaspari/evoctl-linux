//! Sample rate. PipeWire owns the audio clock, so it is set there, not over USB.

use std::io;
use std::process::Command;
use std::sync::{Arc, Mutex};

use crate::device::DeviceSpec;

pub const RATES: [u32; 4] = [44100, 48000, 88200, 96000];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rate {
    /// `None`: PipeWire picks it.
    pub forced: Option<u32>,
    /// `None`: no audio open on the device.
    pub running: Option<u32>,
}

pub fn label(rate: u32) -> String {
    format!("{} kHz", f64::from(rate) / 1000.0)
}

#[derive(Clone)]
pub enum Clock {
    PipeWire,
    /// Forced rate, for `--demo` and tests.
    Memory(Arc<Mutex<Option<u32>>>),
}

impl Clock {
    pub fn memory() -> Self {
        Self::Memory(Arc::default())
    }

    pub fn get(&self, spec: &DeviceSpec) -> io::Result<Rate> {
        Ok(match self {
            Self::PipeWire => Rate {
                forced: parse_forced(&metadata(&[])?).filter(|r| *r > 0),
                running: running(spec),
            },
            Self::Memory(forced) => {
                let forced = *forced.lock().unwrap();
                Rate {
                    forced,
                    running: Some(forced.unwrap_or(48000)),
                }
            }
        })
    }

    /// Lasts until PipeWire restarts.
    pub fn set(&self, rate: Option<u32>) -> io::Result<()> {
        match self {
            Self::PipeWire => {
                metadata(&["clock.force-rate", &rate.unwrap_or(0).to_string()]).map(drop)
            }
            Self::Memory(forced) => {
                *forced.lock().unwrap() = rate;
                Ok(())
            }
        }
    }
}

fn metadata(args: &[&str]) -> io::Result<String> {
    let out = Command::new("pw-metadata")
        .args(["-n", "settings", "0"])
        .args(if args.is_empty() {
            &["clock.force-rate"][..]
        } else {
            args
        })
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other("PipeWire is not running"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into())
}

/// From `update: id:0 key:'clock.force-rate' value:'96000' type:''`.
fn parse_forced(out: &str) -> Option<u32> {
    let line = out.lines().find(|l| l.contains("'clock.force-rate'"))?;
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
                   update: id:0 key:'clock.force-rate' value:'96000' type:''\n";
        assert_eq!(parse_forced(out), Some(96000));
        assert_eq!(parse_forced("nothing"), None);
        assert_eq!(label(44100), "44.1 kHz");
        assert_eq!(label(96000), "96 kHz");
    }

    #[test]
    fn memory_clock() {
        let clock = Clock::memory();
        clock.set(Some(88200)).unwrap();
        let rate = clock.get(&EVO8).unwrap();
        assert_eq!(rate.forced, Some(88200));
        clock.set(None).unwrap();
        assert_eq!(clock.get(&EVO8).unwrap().running, Some(48000));
    }
}
