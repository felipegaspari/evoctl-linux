//! Device specifications for Audient EVO interfaces.

use std::path::Path;

pub const VOL_MIN: f64 = -96.0;
pub const VOL_MAX: f64 = 0.0;
pub const MIX_MIN: f64 = -128.0; // 0x8000 = silence
pub const MIX_MAX: f64 = 6.0; // Windows app limit

#[derive(Debug, PartialEq)]
pub struct DeviceSpec {
    pub name: &'static str,
    pub display_name: &'static str,
    pub usb_pid: &'static str,
    pub dev_path: &'static str,
    pub num_inputs: usize,
    pub num_output_pairs: usize,
    pub gain_min: f64,
    pub gain_max: f64,
    pub mixer_inputs: usize,
    pub mixer_outputs: usize,
    /// Direct monitor blend (EU56), EVO 4 only.
    pub has_monitor: bool,
    /// Loopback source selector (EU51), EVO 8 only.
    pub has_loopback: bool,
    /// Peak meters (MU60 memory). Not tested on EVO 4.
    pub has_meters: bool,
    /// Smartgain (EU58 CS=4, 5). Not tested on EVO 4.
    pub has_smartgain: bool,
}

pub static EVO4: DeviceSpec = DeviceSpec {
    name: "evo4",
    display_name: "EVO 4",
    usb_pid: "0006",
    dev_path: "/dev/evo4",
    num_inputs: 2,
    num_output_pairs: 1,
    gain_min: -8.0,
    gain_max: 50.0,
    mixer_inputs: 6,
    mixer_outputs: 2,
    has_monitor: true,
    has_loopback: false,
    has_meters: false,
    has_smartgain: false,
};

pub static EVO8: DeviceSpec = DeviceSpec {
    name: "evo8",
    display_name: "EVO 8",
    usb_pid: "0007",
    dev_path: "/dev/evo8",
    num_inputs: 4,
    num_output_pairs: 2,
    // Audient's app shows 0 to 58.
    gain_min: -8.0,
    gain_max: 50.0,
    mixer_inputs: 10,
    mixer_outputs: 4,
    has_monitor: false,
    has_loopback: true,
    has_meters: true,
    has_smartgain: true,
};

pub static DEVICES: [&DeviceSpec; 2] = [&EVO4, &EVO8];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Input(usize),
    Output(usize),
}

impl DeviceSpec {
    pub fn by_name(name: &str) -> Option<&'static Self> {
        DEVICES.into_iter().find(|s| s.name == name)
    }

    /// Stereo USB playback pairs that feed the mixer.
    pub fn mixer_sources(&self) -> usize {
        (self.mixer_inputs - self.num_inputs) / 2
    }

    /// Mixer channels: inputs, then computer playback pairs.
    pub fn mixer_channels(&self) -> usize {
        self.num_inputs + self.mixer_sources()
    }

    /// What loopback can record: playback pairs, then mixes.
    pub fn loopback_keys(&self) -> Vec<String> {
        let mixes = (0..self.num_output_pairs).map(|m| self.mix_key(m));
        let all = (0..self.mixer_sources()).map(computer_key).chain(mixes);
        all.filter(|_| self.has_loopback).collect()
    }

    pub fn input_key(&self, i: usize) -> String {
        format!("input{}", i + 1)
    }

    pub fn output_key(&self, pair: usize) -> String {
        if self.num_output_pairs == 1 {
            "output".into()
        } else {
            format!("output{}", pair + 1)
        }
    }

    pub fn target_key(&self, target: Target) -> String {
        match target {
            Target::Input(i) => self.input_key(i),
            Target::Output(i) => self.output_key(i),
        }
    }

    pub fn targets(&self) -> impl Iterator<Item = Target> + use<> {
        let outputs = (0..self.num_output_pairs).map(Target::Output);
        (0..self.num_inputs).map(Target::Input).chain(outputs)
    }

    pub fn parse_target(&self, key: &str) -> Option<Target> {
        self.targets().find(|t| self.target_key(*t) == key)
    }

    fn mix_left(&self, mix: usize) -> usize {
        if self.num_output_pairs == 1 {
            self.num_inputs + 1
        } else {
            mix * 2 + 1
        }
    }

    /// Mixer destination key, e.g. `mix1_2`.
    pub fn mix_key(&self, mix: usize) -> String {
        let left = self.mix_left(mix);
        format!("mix{left}_{}", left + 1)
    }

    pub fn mix_label(&self, mix: usize) -> String {
        let left = self.mix_left(mix);
        format!("{left}|{}", left + 1)
    }

    pub fn is_plugged(&self) -> bool {
        let id = |dir: &Path, file: &str| std::fs::read_to_string(dir.join(file)).ok();
        std::fs::read_dir("/sys/bus/usb/devices").is_ok_and(|devices| {
            devices.flatten().map(|d| d.path()).any(|d| {
                id(&d, "idVendor").is_some_and(|v| v.trim() == "2708")
                    && id(&d, "idProduct").is_some_and(|p| p.trim() == self.usb_pid)
            })
        })
    }
}

/// Computer playback pair, e.g. `computer1_2`.
pub fn computer_key(pair: usize) -> String {
    format!("computer{}_{}", pair * 2 + 1, pair * 2 + 2)
}

/// Name of a computer playback pair in config files, e.g. `output1_2`.
pub fn source_key(pair: usize) -> String {
    format!("output{}_{}", pair * 2 + 1, pair * 2 + 2)
}

pub fn pair_label(pair: usize) -> String {
    format!("{}|{}", pair * 2 + 1, pair * 2 + 2)
}

pub fn detect() -> Vec<&'static DeviceSpec> {
    let present = |s: &&DeviceSpec| Path::new(s.dev_path).exists();
    DEVICES.into_iter().filter(present).collect()
}
