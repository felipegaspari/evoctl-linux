//! Whole `evoctl` sessions against an in-memory device.

use evo::backend::Backend;
use evo::cli;
use evo::config::{Mixer, Store};
use evo::controller::{Controller, Status};
use evo::device::{DeviceSpec, EVO4, EVO8};
use evo::transport::{MU_MIXER, MemTransport};
use serde_json::Value;

struct Session {
    spec: &'static DeviceSpec,
    mem: MemTransport,
    backend: Backend,
    dir: tempfile::TempDir,
}

impl Session {
    fn new(spec: &'static DeviceSpec) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mem = MemTransport::demo(spec);
        let backend = Backend::memory(spec, mem.clone(), Store(dir.path().into()));
        Self {
            spec,
            mem,
            backend,
            dir,
        }
    }

    fn run(&self, line: &str) -> (Option<u8>, String) {
        let args = format!("--device {} {line}", self.spec.name);
        let args: Vec<_> = args.split_whitespace().map(String::from).collect();
        let mut out = Vec::new();
        let code = cli::run(&args, &self.backend, &mut out);
        (code, String::from_utf8(out).unwrap())
    }

    /// Runs a command that must work, and returns its output.
    fn ok(&self, line: &str) -> String {
        let (code, out) = self.run(line);
        assert_eq!(code, Some(0), "{line}");
        out.trim_end().into()
    }

    fn status(&self) -> Status {
        let io = Box::new(self.mem.clone());
        Controller::new(self.spec, io).status().unwrap()
    }

    fn mixer(&self) -> Mixer {
        self.backend.store.load_mixer(self.spec).unwrap().unwrap()
    }

    /// (left, right) dB last sent for a source channel.
    fn levels(&self, input: u16, mix: u16) -> (i16, i16) {
        let mem = self.mem.0.lock().unwrap();
        let db = |side| {
            let cn = input * self.spec.mixer_outputs as u16 + mix * 2 + side;
            let data = &mem.regs[&(0x0100 | cn, MU_MIXER)];
            i16::from_le_bytes([data[0], data[1]]) >> 8
        };
        (db(0), db(1))
    }

    fn writes(&self) -> usize {
        self.mem.0.lock().unwrap().sets.len()
    }
}

#[test]
fn set_then_get() {
    let s = Session::new(&EVO8);
    for (args, value, shown) in [
        (
            "volume -t output2",
            "-30",
            "Volume (output 2): -30.00 dB  (raw=0xE200)",
        ),
        (
            "gain -t input3",
            "12",
            "Gain input3: +12.00 dB  (raw=0x0C00)",
        ),
        ("mute -t output1", "1", "Mute output1: on"),
        ("phantom -t input4", "1", "Phantom 48V input4: on"),
        ("link -t input4", "1", "Link input3+4: on"),
        ("loopback", "mix1_2", "Loopback: mix1_2"),
    ] {
        s.ok(&format!("set {args} {value}"));
        assert_eq!(s.ok(&format!("get {args}")), format!("[GET] {shown}"));
    }
    let status = s.status();
    assert_eq!(status.outputs[0].volume, -10.0);
    assert_eq!(status.links, [false, true]);
    assert_eq!(status.loopback, Some(3));

    s.ok("set volume -50"); // no target: every output
    assert!(s.status().outputs.iter().all(|o| o.volume == -50.0));
}

#[test]
fn smartgain_waits_for_the_device() {
    let s = Session::new(&EVO8);
    s.ok("set link 1 -t input1");
    let out = s.ok("smartgain input2");
    assert!(
        out.ends_with("input1: +24 dB\n[SET] Smartgain input2: +24 dB"),
        "{out}"
    );

    let (code, _) = s.run("smartgain input4"); // silent in the demo
    assert_eq!(code, Some(1));
    assert_eq!(s.status().inputs[3].gain, -8.0);
    assert_eq!(s.ok("smartgain --cancel"), "[SET] Smartgain: stopped");

    let evo4 = Session::new(&EVO4);
    assert_eq!(evo4.run("smartgain input1").0, Some(2));
}

#[test]
fn sample_rate() {
    let s = Session::new(&EVO4);
    s.ok("set rate 88200");
    assert_eq!(
        s.ok("get rate"),
        "[GET] Rate: 88.2 kHz (running at 88.2 kHz)"
    );
    s.ok("set rate auto");
    assert_eq!(s.ok("get rate"), "[GET] Rate: auto (running at 48 kHz)");
    assert_eq!(s.run("set rate 22050").0, Some(2));
}

#[test]
fn bad_usage_writes_nothing() {
    let s = Session::new(&EVO8);
    for line in [
        "set volume 5",
        "set gain 10",
        "set mute 2 -t input1",
        "set loopback mix5_6",
        "set link 1",
        "set monitor 50",
        "mixer input1",
        "mixer input1 --pan nan",
        "mixer computer9_10 --volume 0",
        "mixer input1 --volume 0 --mix-output 2",
    ] {
        assert_eq!(s.run(line).0, Some(2), "{line}");
    }
    let evo4 = Session::new(&EVO4);
    for line in ["set loopback mix3_4", "mixer follow 1"] {
        assert_eq!(evo4.run(line).0, Some(2), "{line}");
    }
    assert_eq!((s.writes(), evo4.writes()), (0, 0));
}

#[test]
fn evo4_monitor() {
    let s = Session::new(&EVO4);
    s.ok("set monitor 100");
    assert_eq!(s.status().monitor, Some(100));
}

#[test]
fn status_formats() {
    let s = Session::new(&EVO8);
    s.ok("set link 1 -t input1");
    let plain = s.ok("status");
    assert!(plain.contains("Output 3|4:") && plain.contains("Loopback: computer1_2"));
    let json: Value = serde_json::from_str(&s.ok("status -f json")).unwrap();
    assert_eq!(json["input2"]["link"], true);
    assert_eq!(json["input3"]["link"], false);
    assert_eq!(json["loopback"], "computer1_2");
}

#[test]
fn mixer_keeps_what_is_not_given() {
    let s = Session::new(&EVO8);
    s.ok("mixer input1 --volume -6 --pan -100");
    assert_eq!(s.levels(0, 0), (-6, -128));
    s.ok("mixer input1 --mute 1");
    assert_eq!(s.levels(0, 0), (-128, -128));
    let out = s.ok("mixer input1 --mute 0");
    let shown = "[SET] Mixer input1 (mix 1|2): volume=-6.0 dB, pan=-100, mute=off, solo=off";
    assert_eq!(out, shown);
    assert_eq!(s.levels(0, 0), (-6, -128));

    // Old name.
    s.ok("mixer output3_4 --volume -9 --mix-output 1");
    s.ok("mixer computer3_4 --pan-l 100 --mix-output 1");
    assert_eq!(s.levels(6, 1), (-128, -9));
    assert_eq!(s.levels(7, 1), (-128, -9));
}

#[test]
fn unknown_mixer_is_an_error() {
    let s = Session::new(&EVO8);
    for line in [
        "mixer input1 --pan 0",
        "mixer input1 --mute 1",
        "mixer input1 --volume 0 --solo 1",
        "mixer follow 1",
    ] {
        assert_eq!(s.run(line).0, Some(1), "{line}");
    }
    assert_eq!(s.writes(), 0);
    s.ok("set link 1 -t input1");
    assert_eq!(s.writes(), 1); // the mix stays as it is
}

#[test]
fn solo_and_follow() {
    let s = Session::new(&EVO8);
    s.ok("mixer input1 --volume -6 --pan -100");
    s.ok("mixer computer1_2 --volume -8");
    s.ok("mixer computer1_2 --volume -20 --mix-output 1");
    s.ok("mixer input1 --solo 1");
    assert_eq!(s.levels(4, 0), (-128, -128));
    assert_eq!(s.levels(4, 1), (-20, -128)); // the other mix has no solo
    s.ok("mixer input1 --solo 0");
    assert_eq!(s.levels(4, 0), (-8, -128));

    s.ok("mixer follow 1");
    assert_eq!(s.levels(4, 1), (-8, -128));
    assert_eq!(s.levels(0, 1), (-6, -128));
    s.ok("mixer follow 0");
    assert_eq!(s.levels(4, 1), (-20, -128));
}

#[test]
fn linked_inputs_share_the_mix() {
    let s = Session::new(&EVO8);
    s.ok("mixer input1 --volume -6");
    s.ok("set link 1 -t input2");
    assert_eq!((s.levels(0, 0), s.levels(1, 0)), ((-6, -128), (-128, -6)));
    s.ok("mixer input2 --volume -9");
    assert_eq!((s.levels(0, 0), s.levels(1, 0)), ((-9, -128), (-128, -9)));
    s.ok("set link 0 -t input1");
    let mixer = s.mixer();
    assert!(mixer.mixes[0][..2].iter().all(|x| x.pans == [0.0]));
}

#[test]
fn presets() {
    let s = Session::new(&EVO8);
    s.ok("mixer input1 --volume -6");
    s.ok("mixer input1 --mute 1 --solo 1");
    s.ok("set link 1 -t input1");
    s.ok("set loopback mix3_4");
    s.ok("set gain 30 -t input1");
    let path = s.dir.path().join("live.json");
    let path = path.to_str().unwrap();
    s.ok(&format!("save {path}"));
    let before = s.status();

    s.ok("set link 0 -t input1");
    s.ok("set gain 5 -t input2");
    s.ok("set loopback computer1_2");
    s.ok("mixer input1 --mute 0");
    s.ok(&format!("load {path}"));
    assert_eq!(s.status(), before);
    let strip = &s.mixer().mixes[0][0];
    assert!(strip.mute && !strip.solo);
    assert!(!std::fs::read_to_string(path).unwrap().contains("solo"));

    let writes = s.writes();
    let bad = s.dir.path().join("bad.json");
    std::fs::write(&bad, r#"{"input1": {"gain": 1}, "loopback": "mix9_9"}"#).unwrap();
    assert_eq!(s.run(&format!("load {}", bad.display())).0, Some(1));
    assert_eq!(s.writes(), writes);
}

/// Files saved before link, mute, solo and follow existed.
#[test]
fn old_files_still_work() {
    let s = Session::new(&EVO8);
    let path = s.dir.path().join("old.json");
    let old = r#"{
        "output1": {"volume": -20.0, "mute": false},
        "input2": {"gain": 7.0, "mute": true, "phantom": false},
        "mixer": {"version": 2, "mix_outputs": {"mix1_2": {"mix_output": 0,
            "inputs": {"input2": {"volume": -0.0, "pan": 100.0}},
            "outputs": {"output1_2": {"output_pair": 0, "volume": -3.0,
                "pan_l": -100.0, "pan_r": 100.0}}}}}
    }"#;
    std::fs::write(&path, old).unwrap();
    s.ok("set link 1 -t input3");
    s.ok(&format!("load {}", path.display()));
    let status = s.status();
    assert_eq!(status.outputs[0].volume, -20.0);
    assert!(status.inputs[1].mute && status.inputs[1].gain == 7.0);
    assert_eq!(status.links, [false, true]); // not in the file: not changed
    assert_eq!((s.levels(1, 0), s.levels(4, 0)), ((-128, 0), (-3, -128)));
    let saved = std::fs::read_to_string(s.backend.store.mixer_file(&EVO8)).unwrap();
    assert!(!saved.contains("-0.0"));
}

#[test]
fn quantum() {
    let s = Session::new(&EVO8);
    assert!(s.ok("set quantum 256").contains("256"));
    assert!(s.ok("get quantum").contains("256"));
    assert!(s.ok("set quantum auto").contains("auto"));
    assert!(s.ok("get quantum").contains("auto"));
}
