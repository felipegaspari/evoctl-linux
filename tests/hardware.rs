//! Opt-in tests on connected devices. Settings are restored afterwards.
//!
//!   cargo test --test hardware -- --ignored --test-threads=1 --skip phantom
//!
//! Phantom power can damage some microphones: drop `--skip phantom` only when safe.
//! The mixer is write-only, so it is not covered here.

use std::thread::sleep;
use std::time::Duration;

use evo::controller::{Controller, Input, PEAK_MIN, Phase, Status};
use evo::device::{DeviceSpec, Target, VOL_MIN, detect};
use evo::transport::{
    EU_INPUT, EU_LOOPBACK, EU_MONITOR, FU_INPUT, FU_OUTPUT, KmodTransport, Transport, mute_address,
};

/// Restores the exact register bytes, even if the test fails.
/// The device can hold values the controller never writes, e.g. -127 dB volume.
struct Guard {
    io: KmodTransport,
    regs: Vec<(u16, u16, Vec<u8>)>,
}

impl Guard {
    fn new(spec: &DeviceSpec) -> Self {
        let mut io = KmodTransport::open(spec).unwrap();
        let mut addresses = vec![];
        // First: linked inputs share gain and mute.
        for pair in 0..spec.num_inputs as u16 / 2 {
            addresses.push((0x0300 | (pair * 2), EU_INPUT, 4));
        }
        if spec.has_loopback {
            addresses.extend([(0x0604, EU_LOOPBACK, 1), (0x0605, EU_LOOPBACK, 1)]);
        }
        for i in 0..spec.num_inputs as u16 {
            addresses.push((i, EU_INPUT, 4)); // phantom
            addresses.push((0x0201 + i, FU_INPUT, 2));
        }
        if spec.has_monitor {
            addresses.push((0, EU_MONITOR, 2));
        }
        for target in spec.targets() {
            let (value, index) = mute_address(target);
            addresses.push((value, index, 4));
        }
        for cn in 1..=spec.num_output_pairs as u16 * 2 {
            addresses.push((0x0200 + cn, FU_OUTPUT, 2));
        }
        let regs = addresses
            .into_iter()
            .map(|(value, index, len)| (value, index, io.get_cur(value, index, len).unwrap()))
            .collect();
        println!("{} before: {regs:02x?}", spec.name);
        Self { io, regs }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        for (value, index, data) in &self.regs {
            if self.io.get_cur(*value, *index, data.len()).ok().as_ref() != Some(data) {
                let _ = self.io.set_cur(*value, *index, data);
                sleep(Duration::from_millis(20));
            }
        }
        // Afterwards: the loopback channels only settle once both are written.
        let mut lost = vec![];
        for (value, index, data) in &self.regs {
            let now = self.io.get_cur(*value, *index, data.len());
            if now.as_ref().ok() != Some(data) {
                lost.push(format!(
                    "{value:#06x} {index:#06x}: {data:02x?} -> {now:02x?}"
                ));
            }
        }
        if !lost.is_empty() {
            eprintln!("NOT RESTORED: {lost:#?}");
            assert!(std::thread::panicking(), "settings not restored");
        }
    }
}

fn each_device(test: impl Fn(&mut Controller)) {
    let devices = detect();
    assert!(
        !devices.is_empty(),
        "no EVO connected, or evo_raw not loaded"
    );
    for spec in devices {
        let _guard = Guard::new(spec);
        let io = KmodTransport::open(spec).unwrap();
        test(&mut Controller::new(spec, Box::new(io)));
    }
}

fn settled(evo: &mut Controller) -> Status {
    sleep(Duration::from_millis(50));
    evo.status().unwrap()
}

/// Each output moves alone. Only quiet levels are used.
#[test]
#[ignore = "needs hardware"]
fn volume() {
    each_device(|evo| {
        let mut expected = evo.status().unwrap();
        for i in 0..expected.outputs.len() {
            for db in [VOL_MIN, -60.0 - i as f64] {
                evo.set_volume(i, db).unwrap();
                expected.outputs[i].volume = db;
                assert_eq!(settled(evo), expected);
            }
        }
    });
}

/// Stereo-linked inputs (1+2, 3+4) follow each other: accept that, and only that.
fn follow<T: PartialEq + Copy>(
    now: &Status,
    expected: &mut Status,
    i: usize,
    field: fn(&mut Input) -> &mut T,
) {
    let value = *field(&mut expected.inputs[i]);
    let partner = i ^ 1;
    if *field(&mut now.inputs[partner].clone()) == value {
        *field(&mut expected.inputs[partner]) = value;
    }
}

/// Each input moves alone, or with its linked partner. Only the low end of the range is used.
#[test]
#[ignore = "needs hardware"]
fn gain() {
    each_device(|evo| {
        let mut expected = evo.status().unwrap();
        for i in 0..expected.inputs.len() {
            for db in [evo.spec.gain_min, evo.spec.gain_min + 5.0 + i as f64] {
                evo.set_gain(i, db).unwrap();
                expected.inputs[i].gain = db;
                let now = settled(evo);
                follow(&now, &mut expected, i, |input| &mut input.gain);
                assert_eq!(now, expected);
            }
        }
    });
}

#[test]
#[ignore = "needs hardware"]
fn mute() {
    each_device(|evo| {
        let mut expected = evo.status().unwrap();
        for target in evo.spec.targets() {
            for _ in 0..2 {
                let mute = expected.mute_mut(target);
                *mute = !*mute;
                evo.set_mute(target, *mute).unwrap();
                let now = settled(evo);
                if let Target::Input(i) = target {
                    follow(&now, &mut expected, i, |input| &mut input.mute);
                }
                assert_eq!(now, expected);
            }
        }
    });
}

/// The even input takes the gain of the odd one, then follows it.
#[test]
#[ignore = "needs hardware"]
fn link() {
    each_device(|evo| {
        for pair in 0..evo.spec.num_inputs / 2 {
            let (odd, even) = (pair * 2, pair * 2 + 1);
            let low = evo.spec.gain_min;
            evo.set_link(pair, false).unwrap();
            evo.set_gain(odd, low + 3.0).unwrap();
            evo.set_gain(even, low + 6.0).unwrap();
            let now = settled(evo);
            assert!(!now.links[pair]);
            assert_eq!(now.inputs[even].gain, low + 6.0);

            evo.set_link(pair, true).unwrap();
            let now = settled(evo);
            assert!(now.links[pair]);
            assert_eq!(now.inputs[even].gain, low + 3.0);

            evo.set_gain(odd, low + 4.0).unwrap();
            for on in [true, false] {
                evo.set_mute(Target::Input(odd), on).unwrap();
                let now = settled(evo);
                assert_eq!(now.inputs[even].gain, low + 4.0);
                assert_eq!(now.inputs[even].mute, on);
            }
        }
    });
}

#[test]
#[ignore = "needs hardware"]
fn loopback() {
    each_device(|evo| {
        for source in (0..evo.spec.loopback_keys().len()).chain([0]) {
            evo.set_loopback(source).unwrap();
            assert_eq!(settled(evo).loopback, Some(source));
        }
    });
}

#[test]
#[ignore = "needs hardware"]
fn monitor() {
    each_device(|evo| {
        if evo.spec.has_monitor {
            for percent in [0, 50, 100] {
                evo.set_monitor(percent).unwrap();
                assert_eq!(settled(evo).monitor, Some(percent));
            }
        }
    });
}

#[test]
#[ignore = "needs hardware, switches 48V"]
fn phantom() {
    each_device(|evo| {
        // Switching 48V pops: keep the outputs silent until it settles.
        for i in 0..evo.spec.num_output_pairs {
            evo.set_volume(i, VOL_MIN).unwrap();
        }
        sleep(Duration::from_millis(50));
        let mut expected = evo.status().unwrap();
        for i in 0..expected.inputs.len() {
            for _ in 0..2 {
                let on = !expected.inputs[i].phantom;
                evo.set_phantom(i, on).unwrap();
                expected.inputs[i].phantom = on;
                assert_eq!(settled(evo), expected);
            }
        }
        sleep(Duration::from_secs(3));
    });
}

/// Starts and cancels it: no signal needed. The gain moves meanwhile, then is restored.
#[test]
#[ignore = "needs hardware"]
fn smartgain() {
    each_device(|evo| {
        if evo.spec.has_smartgain {
            evo.start_smartgain(&[0]).unwrap();
            sleep(Duration::from_millis(500));
            let sg = evo.smartgain().unwrap();
            assert_eq!(sg.phase, Phase::Listening);
            assert!(sg.inputs[0]);
            evo.stop_smartgain().unwrap();
            let sg = settled(evo).smartgain.unwrap();
            assert_eq!(sg.phase, Phase::Idle);
            assert!(sg.inputs.iter().all(|on| !on));
        }
    });
}

/// Reads only.
#[test]
#[ignore = "needs hardware"]
fn meters() {
    each_device(|evo| {
        if evo.spec.has_meters {
            for _ in 0..30 {
                let peaks = evo.peaks().unwrap();
                assert_eq!(peaks.len(), evo.spec.mixer_inputs);
                assert!(peaks.iter().all(|db| (PEAK_MIN..=0.0).contains(db)));
                sleep(Duration::from_millis(33));
            }
        }
    });
}
