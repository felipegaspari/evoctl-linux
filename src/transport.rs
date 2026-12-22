//! USB control transfers: real (`evo_raw` ioctl) or in memory.

use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::sync::{Arc, Mutex};

use crate::device::{DeviceSpec, Target};

pub const FU_OUTPUT: u16 = 0x0A00;
pub const FU_INPUT: u16 = 0x0B00;
pub const EU_LOOPBACK: u16 = 0x3300;
pub const EU_MONITOR: u16 = 0x3800;
pub const EU_INPUT: u16 = 0x3A00;
pub const EU_OUTPUT: u16 = 0x3B00;
pub const MU_MIXER: u16 = 0x3C00;

pub trait Transport: Send {
    fn get_cur(&mut self, value: u16, index: u16, len: usize) -> io::Result<Vec<u8>>;
    fn set_cur(&mut self, value: u16, index: u16, data: &[u8]) -> io::Result<()>;
    /// Memory request. Read only: on similar devices, writing it stores settings.
    fn get_mem(&mut self, value: u16, index: u16, len: usize) -> io::Result<Vec<u8>>;
}

/// Must match `struct evo_ctrl_xfer` in kmod/evo_raw.c.
#[repr(C)]
struct Xfer {
    request_type: u8,
    request: u8,
    value: u16,
    index: u16,
    len: u16,
    data: [u8; 256],
}

/// `_IOWR('E', 0, struct evo_ctrl_xfer)`
const EVO_CTRL_TRANSFER: u32 = (3 << 30) | ((size_of::<Xfer>() as u32) << 16) | (0x45 << 8);
const SET: u8 = 0x21;
const GET: u8 = 0xA1;
const CUR: u8 = 0x01;
const MEM: u8 = 0x03;

pub struct KmodTransport(File);

impl KmodTransport {
    pub fn open(spec: &DeviceSpec) -> io::Result<Self> {
        File::open(spec.dev_path).map(Self)
    }

    fn transfer(&self, xfer: &mut Xfer) -> io::Result<()> {
        // SAFETY: the fd is open and `xfer` has the layout and size encoded in the ioctl number.
        let ret = unsafe { libc::ioctl(self.0.as_raw_fd(), EVO_CTRL_TRANSFER as _, xfer) };
        if ret < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn get(&self, request: u8, value: u16, index: u16, len: usize) -> io::Result<Vec<u8>> {
        let mut xfer = Xfer {
            request_type: GET,
            request,
            value,
            index,
            len: len as u16,
            data: [0; 256],
        };
        self.transfer(&mut xfer)?;
        Ok(xfer.data[..usize::from(xfer.len).min(len)].to_vec())
    }
}

impl Transport for KmodTransport {
    fn get_cur(&mut self, value: u16, index: u16, len: usize) -> io::Result<Vec<u8>> {
        self.get(CUR, value, index, len)
    }

    fn get_mem(&mut self, value: u16, index: u16, len: usize) -> io::Result<Vec<u8>> {
        self.get(MEM, value, index, len)
    }

    fn set_cur(&mut self, value: u16, index: u16, data: &[u8]) -> io::Result<()> {
        let mut xfer = Xfer {
            request_type: SET,
            request: CUR,
            value,
            index,
            len: data.len() as u16,
            data: [0; 256],
        };
        xfer.data[..data.len()].copy_from_slice(data);
        self.transfer(&mut xfer)
    }
}

#[derive(Default)]
pub struct Memory {
    pub regs: HashMap<(u16, u16), Vec<u8>>,
    pub sets: Vec<(u16, u16, Vec<u8>)>,
    /// When set, every transfer fails with this errno.
    pub fail: Option<i32>,
    /// Raw peak of each mixer input. Empty: meters are rejected.
    pub peaks: Vec<u16>,
    /// State reads left before Smartgain moves on.
    smartgain_reads: u32,
}

const SMARTGAIN: (u16, u16) = (0x0500, EU_INPUT);

impl Memory {
    /// Smartgain listens, then sets 24 dB on inputs with signal, or fails.
    fn smartgain_step(&mut self) {
        let state = self.regs.get(&SMARTGAIN).map_or(0, |d| d[0]);
        if !matches!(state, 3 | 4) {
            return;
        }
        self.smartgain_reads = self.smartgain_reads.saturating_sub(1);
        if self.smartgain_reads > 0 {
            return;
        }
        let chosen: Vec<u16> = (0..4)
            .filter(|i| {
                self.regs
                    .get(&(0x0400 | i, EU_INPUT))
                    .is_some_and(|d| d[0] == 1)
            })
            .collect();
        let heard = chosen
            .iter()
            .all(|&i| self.peaks.get(usize::from(i)) != Some(&0));
        let next = if state == 3 && heard {
            for &i in &chosen {
                self.write(0x0201 + i, FU_INPUT, &(24i16 * 256).to_le_bytes());
            }
            self.smartgain_reads = 5;
            4
        } else {
            if state == 3 {
                for &i in &chosen {
                    self.write(0x0201 + i, FU_INPUT, &(-8i16 * 256).to_le_bytes());
                }
            }
            for i in chosen {
                self.regs.insert((0x0400 | i, EU_INPUT), vec![0; 4]);
            }
            if state == 3 { 5 } else { 0 }
        };
        self.regs.insert(SMARTGAIN, vec![next, 0, 0, 0]);
    }

    /// Stores a value and what the device derives from it.
    fn write(&mut self, value: u16, index: u16, data: &[u8]) {
        self.regs.insert((value, index), data.to_vec());
        let (cs, cn) = (value >> 8, value & 0xFF);
        match (index, cs) {
            (FU_INPUT, 2) if self.is_linked(cn - 1) => {
                let partner = ((cn - 1) ^ 1) + 1;
                self.regs.insert((0x0200 | partner, index), data.to_vec());
            }
            (EU_INPUT, 2) if self.is_linked(cn) => {
                self.regs.insert((value ^ 1, index), data.to_vec());
            }
            (EU_INPUT, 3) => {
                self.regs.insert((value ^ 1, index), data.to_vec());
                if data[0] == 1 {
                    // The partner takes the settings of the input that was written.
                    for address in [(0x0201 + cn, FU_INPUT), (0x0200 | cn, EU_INPUT)] {
                        if let Some(data) = self.regs.get(&address).cloned() {
                            self.write(address.0, address.1, &data);
                        }
                    }
                }
            }
            (EU_LOOPBACK, 6) => {
                self.regs.insert((value ^ 1, index), vec![data[0] ^ 1]);
            }
            (EU_INPUT, 5) if data[0] == 2 => {
                self.regs.insert(SMARTGAIN, vec![3, 0, 0, 0]);
                self.smartgain_reads = 20;
            }
            _ => {}
        }
    }

    fn is_linked(&self, input: u16) -> bool {
        let flag = self.regs.get(&(0x0300 | input, EU_INPUT));
        flag.is_some_and(|d| d[0] == 1)
    }
}

/// Register map standing in for a device (`--demo`, tests).
#[derive(Clone, Default)]
pub struct MemTransport(pub Arc<Mutex<Memory>>);

impl MemTransport {
    pub fn demo(spec: &DeviceSpec) -> Self {
        let mem = Self::default();
        let mut m = mem.0.lock().unwrap();
        for cn in 1..=spec.num_output_pairs as u16 * 2 {
            let vol = (-10i16 * 256).to_le_bytes().to_vec();
            m.regs.insert((0x0200 | cn, FU_OUTPUT), vol);
        }
        for cn in 1..=spec.num_inputs as u16 {
            let gain = (20i16 * 256).to_le_bytes().to_vec();
            m.regs.insert((0x0200 | cn, FU_INPUT), gain);
        }
        m.regs.insert((0, EU_MONITOR), vec![64, 0]);
        m.write(0x0604, EU_LOOPBACK, &[6]);
        if spec.has_meters {
            let peaks = [8000, 6000, 3000, 0, 20000, 17000];
            m.peaks = peaks.into_iter().chain([0; 4]).collect();
        }
        drop(m);
        mem
    }
}

impl Transport for MemTransport {
    fn get_cur(&mut self, value: u16, index: u16, len: usize) -> io::Result<Vec<u8>> {
        let mut m = self.0.lock().unwrap();
        if let Some(errno) = m.fail {
            return Err(io::Error::from_raw_os_error(errno));
        }
        if (value, index) == SMARTGAIN {
            m.smartgain_step();
        }
        if index == MU_MIXER {
            return Err(io::Error::from_raw_os_error(libc::EPIPE)); // write-only, like the device
        }
        let mut data = m.regs.get(&(value, index)).cloned().unwrap_or_default();
        data.resize(len, 0);
        Ok(data)
    }

    fn get_mem(&mut self, value: u16, index: u16, len: usize) -> io::Result<Vec<u8>> {
        let m = self.0.lock().unwrap();
        if let Some(errno) = m.fail {
            return Err(io::Error::from_raw_os_error(errno));
        }
        if (value, index) != (0, MU_MIXER) || m.peaks.is_empty() {
            return Err(io::Error::from_raw_os_error(libc::EPIPE));
        }
        let data = m.peaks.iter().flat_map(|p| p.to_le_bytes());
        Ok(data.take(len).collect())
    }

    fn set_cur(&mut self, value: u16, index: u16, data: &[u8]) -> io::Result<()> {
        let mut m = self.0.lock().unwrap();
        if let Some(errno) = m.fail {
            return Err(io::Error::from_raw_os_error(errno));
        }
        m.write(value, index, data);
        m.sets.push((value, index, data.to_vec()));
        Ok(())
    }
}

/// `(wValue, wIndex)` of a mute switch.
pub fn mute_address(target: Target) -> (u16, u16) {
    match target {
        Target::Input(i) => (0x0200 + i as u16, EU_INPUT),
        // One flag per channel, the device mirrors it to the other one of the pair.
        Target::Output(i) => (0x0100 + 2 * i as u16, EU_OUTPUT),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ioctl_layout() {
        assert_eq!(size_of::<Xfer>(), 264);
        assert_eq!(EVO_CTRL_TRANSFER, 0xC108_4500);
        assert_eq!(std::mem::offset_of!(Xfer, data), 8);
    }
}
