//! EVO controls on top of raw transfers. Protocol notes: dev/DESIGN.md.

use std::f64::consts::FRAC_PI_2;
use std::io;
use std::time::Duration;

use crate::device::{DeviceSpec, MIX_MAX, MIX_MIN, Target, VOL_MAX, VOL_MIN};
use crate::transport::{
    EU_INPUT, EU_LOOPBACK, EU_MONITOR, FU_INPUT, FU_OUTPUT, MU_MIXER, Transport, mute_address,
};

#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    pub volume: f64,
    pub mute: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Input {
    pub gain: f64,
    pub mute: bool,
    pub phantom: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    pub monitor: Option<i64>,
    pub outputs: Vec<Output>,
    pub inputs: Vec<Input>,
    /// Stereo link, one per pair of inputs.
    pub links: Vec<bool>,
    /// Index in `DeviceSpec::loopback_keys`.
    pub loopback: Option<usize>,
}

impl Status {
    pub fn mute_mut(&mut self, target: Target) -> &mut bool {
        match target {
            Target::Input(i) => &mut self.inputs[i].mute,
            Target::Output(i) => &mut self.outputs[i].mute,
        }
    }
}

/// Linked inputs stay silent, while reporting mute off, if a gain write follows
/// an unmute too soon. Seen on EVO 8 up to 30 ms.
const UNMUTE_TIME: Duration = Duration::from_millis(100);

/// UAC2 Q8.8.
pub fn db_to_usb(db: f64) -> i16 {
    (db * 256.0).round_ties_even() as i16
}

pub fn usb_to_db(raw: i16) -> f64 {
    f64::from(raw) / 256.0
}

/// The device uses 1 dB gain steps. `+ 0.0` turns -0.0 into 0.0.
fn snap_gain(db: f64) -> f64 {
    db.round_ties_even() + 0.0
}

/// Lowest meter reading.
pub const PEAK_MIN: f64 = -100.0;

/// Meter reading to dBFS: 65536 would be full scale.
pub fn peak_to_db(raw: u16) -> f64 {
    (20.0 * (f64::from(raw) / 65536.0).log10()).max(PEAK_MIN)
}

/// Equal-power pan, -100 (left) to 100 (right). Returns (left, right) dB.
pub fn pan_to_lr(volume: f64, pan: f64) -> (f64, f64) {
    let angle = (pan.clamp(-100.0, 100.0) + 100.0) / 200.0 * FRAC_PI_2;
    let db = |lin: f64| {
        let att = if lin > 1e-10 {
            20.0 * lin.log10()
        } else {
            MIX_MIN
        };
        (volume + att).max(MIX_MIN)
    };
    (db(angle.cos()), db(angle.sin()))
}

pub struct Controller {
    pub spec: &'static DeviceSpec,
    io: Box<dyn Transport>,
}

impl Controller {
    pub fn new(spec: &'static DeviceSpec, io: Box<dyn Transport>) -> Self {
        Self { spec, io }
    }

    fn get_db(&mut self, unit: u16, cn: usize) -> io::Result<f64> {
        let data = self.io.get_cur(0x0200 | cn as u16, unit, 2)?;
        let raw = data.first_chunk().ok_or(io::ErrorKind::UnexpectedEof)?;
        Ok(usb_to_db(i16::from_le_bytes(*raw)))
    }

    fn set_db(&mut self, unit: u16, cn: usize, db: f64) -> io::Result<()> {
        let data = db_to_usb(db).to_le_bytes();
        self.io.set_cur(0x0200 | cn as u16, unit, &data)
    }

    fn get_flag(&mut self, value: u16, index: u16) -> io::Result<bool> {
        Ok(self.io.get_cur(value, index, 4)? == [1, 0, 0, 0])
    }

    /// Extension units ignore anything but full 4-byte writes.
    fn set_flag(&mut self, value: u16, index: u16, on: bool) -> io::Result<()> {
        self.io.set_cur(value, index, &[on.into(), 0, 0, 0])
    }

    pub fn volume(&mut self, pair: usize) -> io::Result<f64> {
        self.get_db(FU_OUTPUT, pair * 2 + 1)
    }

    /// Sets both channels of the pair.
    pub fn set_volume(&mut self, pair: usize, db: f64) -> io::Result<()> {
        let db = db.clamp(VOL_MIN, VOL_MAX);
        self.set_db(FU_OUTPUT, pair * 2 + 1, db)?;
        self.set_db(FU_OUTPUT, pair * 2 + 2, db)
    }

    pub fn gain_raw(&mut self, input: usize) -> io::Result<f64> {
        self.get_db(FU_INPUT, input + 1)
    }

    pub fn gain(&mut self, input: usize) -> io::Result<f64> {
        self.gain_raw(input).map(snap_gain)
    }

    pub fn set_gain(&mut self, input: usize, db: f64) -> io::Result<()> {
        let db = db.clamp(self.spec.gain_min, self.spec.gain_max);
        self.set_db(FU_INPUT, input + 1, db)
    }

    pub fn mute(&mut self, target: Target) -> io::Result<bool> {
        let (value, index) = mute_address(target);
        self.get_flag(value, index)
    }

    pub fn set_mute(&mut self, target: Target, on: bool) -> io::Result<()> {
        let (value, index) = mute_address(target);
        let unmutes = !on && matches!(target, Target::Input(_)) && self.mute(target)?;
        self.set_flag(value, index, on)?;
        if unmutes {
            std::thread::sleep(UNMUTE_TIME);
        }
        Ok(())
    }

    pub fn phantom(&mut self, input: usize) -> io::Result<bool> {
        self.get_flag(input as u16, EU_INPUT)
    }

    pub fn set_phantom(&mut self, input: usize, on: bool) -> io::Result<()> {
        self.set_flag(input as u16, EU_INPUT, on)
    }

    /// 0 = input only, 100 = playback only. Callers must check `has_monitor`:
    /// a bad EU56 request can lock the unit until it is re-plugged.
    pub fn monitor(&mut self) -> io::Result<i64> {
        assert!(self.spec.has_monitor);
        let data = self.io.get_cur(0, EU_MONITOR, 2)?;
        let raw = data.first_chunk().ok_or(io::ErrorKind::UnexpectedEof)?;
        let raw = f64::from(u16::from_le_bytes(*raw));
        Ok((raw * 100.0 / 127.0).round_ties_even() as i64)
    }

    pub fn set_monitor(&mut self, percent: i64) -> io::Result<()> {
        assert!(self.spec.has_monitor);
        let raw = (percent.clamp(0, 100) as f64 * 127.0 / 100.0).round_ties_even();
        self.io.set_cur(0, EU_MONITOR, &(raw as u16).to_le_bytes())
    }

    pub fn status(&mut self) -> io::Result<Status> {
        let spec = self.spec;
        Ok(Status {
            monitor: spec.has_monitor.then(|| self.monitor()).transpose()?,
            outputs: (0..spec.num_output_pairs)
                .map(|i| {
                    Ok(Output {
                        volume: self.volume(i)?,
                        mute: self.mute(Target::Output(i))?,
                    })
                })
                .collect::<io::Result<_>>()?,
            inputs: (0..spec.num_inputs)
                .map(|i| {
                    Ok(Input {
                        gain: self.gain(i)?,
                        mute: self.mute(Target::Input(i))?,
                        phantom: self.phantom(i)?,
                    })
                })
                .collect::<io::Result<_>>()?,
            links: (0..spec.num_inputs / 2)
                .map(|p| self.link(p))
                .collect::<io::Result<_>>()?,
            loopback: if spec.has_loopback {
                self.loopback()?
            } else {
                None
            },
        })
    }

    /// Stereo link of inputs 1+2 (pair 0) or 3+4 (pair 1).
    pub fn link(&mut self, pair: usize) -> io::Result<bool> {
        match self.get_flag(0x0300 | (pair * 2) as u16, EU_INPUT) {
            // Not tested on EVO 4: a refusal must not hide everything else.
            Err(e) if e.raw_os_error() == Some(libc::EPIPE) => Ok(false),
            linked => linked,
        }
    }

    /// Linked inputs share gain and mute: the even one takes those of the odd one.
    pub fn set_link(&mut self, pair: usize, on: bool) -> io::Result<()> {
        self.set_flag(0x0300 | (pair * 2) as u16, EU_INPUT, on)
    }

    /// Index in `DeviceSpec::loopback_keys`, `None` for a source we do not know.
    pub fn loopback(&mut self) -> io::Result<Option<usize>> {
        assert!(self.spec.has_loopback);
        let data = self.io.get_cur(0x0604, EU_LOOPBACK, 1)?;
        let raw = usize::from(*data.first().ok_or(io::ErrorKind::UnexpectedEof)?);
        let count = self.spec.loopback_keys().len();
        Ok((0..count).find(|i| 6 + i * 2 == raw))
    }

    pub fn set_loopback(&mut self, source: usize) -> io::Result<()> {
        assert!(source < self.spec.loopback_keys().len());
        let left = (6 + source * 2) as u8;
        self.io.set_cur(0x0604, EU_LOOPBACK, &[left])?;
        self.io.set_cur(0x0605, EU_LOOPBACK, &[left + 1])
    }

    /// Peak of each mixer input since the last call, in dBFS.
    /// Inputs are measured after gain, but before mute.
    pub fn peaks(&mut self) -> io::Result<Vec<f64>> {
        assert!(self.spec.has_meters);
        let len = self.spec.mixer_inputs * 2;
        let data = self.io.get_mem(0, MU_MIXER, len)?;
        if data.len() < len {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let raw = data.as_chunks().0.iter().map(|b| u16::from_le_bytes(*b));
        Ok(raw.map(peak_to_db).collect())
    }

    /// MU60 levels are write-only: `config::Mixer` keeps the state.
    pub fn set_crosspoint(&mut self, input: usize, output: usize, db: f64) -> io::Result<()> {
        let cn = input * self.spec.mixer_outputs + output;
        let data = db_to_usb(db.clamp(MIX_MIN, MIX_MAX)).to_le_bytes();
        self.io.set_cur(0x0100 | cn as u16, MU_MIXER, &data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::{EVO4, EVO8};
    use crate::transport::MemTransport;

    struct NoLink(MemTransport);

    impl Transport for NoLink {
        fn get_cur(&mut self, value: u16, index: u16, len: usize) -> io::Result<Vec<u8>> {
            if index == EU_INPUT && value >> 8 == 3 {
                return Err(io::Error::from_raw_os_error(libc::EPIPE));
            }
            self.0.get_cur(value, index, len)
        }

        fn set_cur(&mut self, value: u16, index: u16, data: &[u8]) -> io::Result<()> {
            self.0.set_cur(value, index, data)
        }

        fn get_mem(&mut self, value: u16, index: u16, len: usize) -> io::Result<Vec<u8>> {
            self.0.get_mem(value, index, len)
        }
    }

    #[test]
    fn unmuting_an_input_takes_time() {
        let mut evo = Controller::new(&EVO8, Box::new(MemTransport::demo(&EVO8)));
        let mut time = |on| {
            let start = std::time::Instant::now();
            evo.set_mute(Target::Input(0), on).unwrap();
            start.elapsed()
        };
        assert!(time(false) < UNMUTE_TIME); // already off
        assert!(time(true) < UNMUTE_TIME);
        assert!(time(false) >= UNMUTE_TIME);
    }

    #[test]
    fn peaks_in_dbfs() {
        let mem = MemTransport::demo(&EVO8);
        mem.0.lock().unwrap().peaks = vec![65535, 32768, 1, 0, 0, 0, 0, 0, 0, 656];
        let peaks = Controller::new(&EVO8, Box::new(mem)).peaks().unwrap();
        let rounded: Vec<_> = peaks.iter().map(|db| db.round()).collect();
        let quiet = PEAK_MIN;
        let expected = [
            0.0, -6.0, -96.0, quiet, quiet, quiet, quiet, quiet, quiet, -40.0,
        ];
        assert_eq!(rounded, expected);
    }

    #[test]
    fn status_without_stereo_link() {
        let io = NoLink(MemTransport::demo(&EVO4));
        let status = Controller::new(&EVO4, Box::new(io)).status().unwrap();
        assert_eq!(status.links, [false]);
        assert_eq!(status.inputs[1].gain, 20.0);
    }
}
