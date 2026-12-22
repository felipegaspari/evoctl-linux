//! Drives the real UI headless, against an in-memory device.

use std::time::{Duration, Instant};

use eframe::egui::accesskit::Role;
use eframe::egui::{Event, Key, Modifiers, MouseWheelUnit, TouchPhase, Vec2, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

use super::*;
use crate::config::Settings;
use crate::controller::Controller;
use crate::device::{EVO4, EVO8};
use crate::transport::{FU_INPUT, FU_OUTPUT, MU_MIXER, MemTransport};

struct Bench {
    ui: Harness<'static, Option<App>>,
    mem: MemTransport,
    spec: Spec,
    dir: tempfile::TempDir,
}

impl Bench {
    /// The mixer levels are known, as after a first use.
    fn new(spec: Spec) -> Self {
        let mut mixer = Mixer::new(spec);
        for mix in &mut mixer.mixes {
            mix.iter_mut().for_each(|s| s.volume = -10.0);
        }
        Self::with(spec, Some(mixer))
    }

    fn with(spec: Spec, mixer: Option<Mixer>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mem = MemTransport::demo(spec);
        let store = Store(dir.path().into());
        if let Some(mixer) = mixer {
            store.save_mixer(spec, &mixer).unwrap();
        }
        let mut backend = Some(Backend::memory(spec, mem.clone(), store));
        let show = move |ui: &mut Ui, app: &mut Option<App>| {
            let app =
                app.get_or_insert_with(|| App::new(ui.ctx(), backend.take().unwrap(), None, false));
            app.show(ui);
        };
        let ui = Harness::builder()
            .with_size(WINDOW)
            .build_ui_state(show, None);
        let mut bench = Self { ui, mem, spec, dir };
        bench.until(|b| b.app().is_ready());
        bench
    }

    fn app(&self) -> &App {
        self.ui.state().as_ref().unwrap()
    }

    fn until(&mut self, done: impl Fn(&Self) -> bool) {
        let limit = Instant::now() + Duration::from_secs(5);
        while !done(self) {
            assert!(Instant::now() < limit, "timed out");
            std::thread::sleep(Duration::from_millis(5));
            self.ui.step();
        }
    }

    /// What the device itself reports.
    fn device(&self) -> Status {
        let io = Box::new(self.mem.clone());
        Controller::new(self.spec, io).status().unwrap()
    }

    fn until_device(&mut self, done: impl Fn(&Status) -> bool) {
        self.until(|b| done(&b.device()));
    }

    fn text(&mut self, text: &str) {
        for c in text.chars() {
            self.ui.event(Event::Text(c.into()));
            self.ui.step();
        }
    }

    fn key(&mut self, key: Key) {
        self.ui.key_press(key);
        self.ui.step();
    }

    fn click(&mut self, label: &str) {
        self.ui.get_by_label(label).click();
        self.ui.run_steps(3);
    }

    /// A button whose text is also a column title.
    fn click_button(&mut self, label: &str) {
        self.ui.get_by_role_and_label(Role::Button, label).click();
        self.ui.run_steps(3);
    }

    /// Clicks a value box, replaces its text and presses `key`.
    fn type_into(&mut self, control: &str, text: &str, key: Key) {
        self.click(&format!("{control} value"));
        self.ui.key_press_modifiers(Modifiers::COMMAND, Key::A);
        self.ui.step();
        self.text(text);
        self.key(key);
        self.ui.run_steps(2);
    }

    fn set(&mut self, control: &str, text: &str) {
        self.type_into(control, text, Key::Enter);
    }

    fn mix(&mut self, title: &str) {
        self.click_button(title);
    }

    fn drag(&mut self, label: &str, by: Vec2) {
        let start = self.ui.get_by_label(label).rect().center();
        self.ui.drag_at(start);
        self.ui.step();
        for i in 1..=10 {
            self.ui.hover_at(start + by * (i as f32 / 10.0));
            self.ui.step();
        }
        self.ui.drop_at(start + by);
        self.ui.step();
    }

    /// Last level sent to a mixer crosspoint, in whole dB.
    fn crosspoint(&self, input: u16, output: u16) -> Option<i16> {
        let cn = input * self.spec.mixer_outputs as u16 + output;
        let mem = self.mem.0.lock().unwrap();
        let data = mem.regs.get(&(0x0100 | cn, MU_MIXER))?;
        Some(i16::from_le_bytes([data[0], data[1]]) >> 8)
    }

    fn until_level(&mut self, input: u16, output: u16, db: i16) {
        self.until(|b| b.crosspoint(input, output) == Some(db));
    }

    fn sets(&self) -> usize {
        self.mem.0.lock().unwrap().sets.len()
    }
}

#[test]
fn mouse_controls_reach_the_device() {
    let mut b = Bench::new(&EVO8);
    b.click("Input 3 mute");
    b.until_device(|s| s.inputs[2].mute && !s.inputs[1].mute);
    b.click("Input 2 48V");
    b.until_device(|s| s.inputs[1].phantom && !s.inputs[0].phantom);
    b.click("Output 3|4 mute");
    b.until_device(|s| s.outputs[1].mute && !s.outputs[0].mute);
    b.click("Loopback Mix 3|4");
    b.until_device(|s| s.loopback == Some(4));

    b.drag("Output 3|4 level", vec2(0.0, 80.0));
    b.until_device(|s| s.outputs[1].volume < -20.0 && s.outputs[0].volume == -10.0);
    b.drag("Input 1 gain", vec2(30.0, 0.0));
    b.until_device(|s| s.inputs[0].gain > 25.0);
}

/// Seen on a real EVO 8: -127 dB volume and 15.5 dB gain.
#[test]
fn looking_never_writes() {
    let mut b = Bench::with(&EVO8, None);
    {
        let mut m = b.mem.0.lock().unwrap();
        for cn in [3, 4] {
            m.regs.insert((0x0200 | cn, FU_OUTPUT), vec![0x00, 0x81]);
        }
        m.regs.insert((0x0201, FU_INPUT), vec![0x80, 0x0f]);
    }
    b.until(|b| b.app().status.as_ref().unwrap().outputs[1].volume == -127.0);
    for label in ["Output 3|4 level", "Input 1 gain", "Computer 1|2 level"] {
        b.click(label);
    }
    b.mix("Output 3|4");
    b.mix("Output 1|2");
    std::thread::sleep(Duration::from_millis(300));
    b.ui.run_steps(5);
    assert_eq!(b.mem.0.lock().unwrap().sets, []);
    assert!(!b.dir.path().join("evo8").exists());

    b.drag("Output 3|4 level", vec2(0.0, -40.0));
    b.until_device(|s| (-60.0..-20.0).contains(&s.outputs[1].volume));
}

#[test]
fn clicking_a_fader_does_not_move_it() {
    let mut b = Bench::new(&EVO8);
    for label in ["Output 1|2 level", "Input 2 level"] {
        b.click(label);
        b.ui.run_steps(5);
    }
    assert_eq!(b.sets(), 0);
}

#[test]
fn wheel_moves_one_step() {
    let mut b = Bench::new(&EVO8);
    let at = b.ui.get_by_label("Input 1 gain").rect().center();
    b.ui.hover_at(at);
    b.ui.step();
    b.ui.event(Event::MouseWheel {
        unit: MouseWheelUnit::Line,
        delta: vec2(0.0, 1.0),
        phase: TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: Modifiers::NONE,
    });
    b.ui.step();
    b.until_device(|s| s.inputs[0].gain == 21.0);
}

#[test]
fn typing_values() {
    let mut b = Bench::new(&EVO8);
    b.set("Input 2 gain", "26");
    b.until_device(|s| s.inputs[1].gain == 26.0);
    b.set("Input 2 level", "-6");
    b.until(|b| b.app().mixer.mixes[0][1].volume == -6.0);

    b.mix("Output 3|4");
    b.set("Computer 1|2 level", "-11");
    b.click("Computer 1|2 solo");
    let strip = b.app().mixer.mixes[1][4].clone();
    assert!(strip.solo && strip.volume == -11.0);
    assert!(!b.app().mixer.mixes[0][4].solo);

    b.set("Output 3|4 level", "-42");
    b.until_device(|s| s.outputs[1].volume == -42.0);
    b.type_into("Output 3|4 level", "9", Key::Escape);
    b.ui.run_steps(5);
    assert_eq!(b.device().outputs[1].volume, -42.0);
}

#[test]
fn keys_do_nothing_outside_dialogs() {
    let mut b = Bench::new(&EVO8);
    b.text("lm}]Pgsq");
    for key in [Key::Tab, Key::ArrowRight, Key::ArrowDown, Key::Enter] {
        b.key(key);
    }
    b.ui.key_press_modifiers(Modifiers::COMMAND, Key::S);
    b.ui.run_steps(5);
    assert!(b.app().dialog.is_none());
    assert_eq!((b.sets(), b.app().mix), (0, 0));
}

#[test]
fn linking_makes_one_channel() {
    let mut b = Bench::new(&EVO8);
    b.set("Input 1 gain", "25");
    b.click("Link 1+2");
    b.until_device(|s| s.links == [true, false] && s.inputs[1].gain == 25.0);
    // Input 1 only left, input 2 only right, in both mixes.
    b.until_level(1, 3, -10);
    for (input, output, db) in [(0, 0, -10), (0, 1, -128), (1, 0, -128), (1, 1, -10)] {
        assert_eq!(b.crosspoint(input, output), Some(db));
    }
    b.ui.run_steps(3);
    assert!(b.ui.query_by_label("Input 1 gain").is_none());

    b.set("Input 1|2 gain", "26");
    b.click("Input 1|2 mute");
    b.until_device(|s| s.inputs[..2].iter().all(|i| i.gain == 26.0 && i.mute));
    b.drag("Input 1|2 level", vec2(0.0, 40.0));
    let mix = &b.app().mixer.mixes[0];
    assert!(mix[0].volume < -11.0 && mix[0].volume == mix[1].volume);
    b.click("Input 2 48V");
    b.until_device(|s| s.inputs[1].phantom && !s.inputs[0].phantom);

    b.click("Link 1+2");
    b.until_device(|s| s.links == [false, false]);
    assert!(b.app().mixer.mixes[0][..2].iter().all(|s| s.pans == [0.0]));
}

#[test]
fn linking_on_the_device_keeps_the_mix() {
    let mut b = Bench::new(&EVO8);
    let before = b.app().mixer.clone();
    let io = Box::new(b.mem.clone());
    Controller::new(&EVO8, io).set_link(1, true).unwrap();
    b.until(|b| b.app().is_linked(1));
    b.ui.run_steps(5);
    assert!(b.ui.query_by_label("Input 3|4 level").is_some());
    assert_eq!(b.app().mixer, before);
    assert_eq!(b.sets(), 1);
}

#[test]
fn mute_and_solo_in_one_mix() {
    let mut b = Bench::new(&EVO8);
    b.click("Computer 1|2 mix mute");
    b.until_level(4, 0, -128);
    assert_eq!(b.crosspoint(4, 2), None); // mix 3|4 not touched
    b.click("Computer 1|2 mix mute");
    b.until_level(4, 0, -10);

    b.click("Input 1 solo");
    b.until_level(4, 0, -128);
    b.until_level(1, 0, -128);
    b.click("Input 1 solo");
    b.until_level(4, 0, -10);
    assert_eq!(b.app().mixer.mixes[0][4].volume, -10.0);
}

#[test]
fn second_output_can_follow_the_first() {
    let mut b = Bench::new(&EVO8);
    b.mix("Output 3|4");
    b.set("Computer 1|2 level", "-30");
    b.until_level(4, 2, -30);

    b.click("3|4 same as 1|2");
    b.until_level(4, 2, -10);
    assert!(b.ui.query_by_label("Output 3|4").is_some());
    b.set("Computer 1|2 level", "-20");
    b.until_level(4, 0, -20);
    b.until_level(4, 2, -20);

    b.click("3|4 same as 1|2");
    b.until_level(4, 2, -30);
    assert_eq!(b.crosspoint(4, 0), Some(-20));
}

#[test]
fn meters_show_each_channel_and_hold_clipping() {
    let mut b = Bench::new(&EVO8);
    let set = |b: &Bench, i: usize, raw| b.mem.0.lock().unwrap().peaks[i] = raw;
    b.until(|b| b.app().meters.len() == 10);
    set(&b, 2, 65535); // input 3
    set(&b, 9, 65535); // computer 6
    b.until(|b| b.app().meters[2].clip && b.app().meters[9].clip);
    set(&b, 2, 0);
    set(&b, 9, 0);
    b.until(|b| b.app().meters[2].level < -10.0);
    assert!(b.app().meters[2].clip);
    let on: Vec<_> = b.app().meters.iter().map(|m| m.clip).collect();
    assert_eq!(on.iter().filter(|on| **on).count(), 2);

    b.click("Input 3 meter");
    assert!(!b.app().meters[2].clip && b.app().meters[9].clip);
    b.click("Computer 5|6 meter");
    assert!(!b.app().meters[9].clip);

    b.click("Link 1+2");
    b.ui.run_steps(3);
    assert!(b.ui.query_by_label("Input 1|2 meter").is_some());
}

#[test]
fn meters_hide_when_the_device_has_none() {
    let b = Bench::new(&EVO4);
    assert!(b.ui.query_by_label("Input 1 meter").is_none());

    let mut b = Bench::new(&EVO8);
    b.until(|b| b.ui.query_by_label("Input 1 meter").is_some());
    b.mem.0.lock().unwrap().peaks.clear();
    b.until(|b| b.ui.query_by_label("Input 1 meter").is_none());
    b.click("Input 1 mute");
    b.until_device(|s| s.inputs[0].mute);
}

#[test]
fn unknown_levels_are_not_replaced() {
    let mut b = Bench::with(&EVO8, None);
    b.click("Computer 1|2 solo");
    b.click("3|4 same as 1|2");
    b.ui.run_steps(5);
    assert_eq!(b.sets(), 0);
    b.click("Link 3+4");
    b.until_device(|s| s.links[1]);
    b.ui.run_steps(5);
    assert_eq!(b.crosspoint(2, 0), None);

    b.click("Send these levels");
    b.until_level(9, 3, -128);
}

#[test]
fn evo4_monitor() {
    let mut b = Bench::new(&EVO4);
    b.set("Monitor mix level", "75");
    b.until_device(|s| s.monitor == Some(75));
    assert!(b.ui.query_by_label("Loopback mix").is_some());
}

#[test]
fn presets_round_trip() {
    let mut b = Bench::new(&EVO8);
    b.click("Save");
    b.key(Key::Enter);
    b.until(|b| b.dir.path().join("evo8/config.json").exists());
    assert!(b.app().dialog.is_none());

    b.set("Input 1 gain", "25");
    b.until_device(|s| s.inputs[0].gain == 25.0);
    b.click("Link 1+2");
    b.until_device(|s| s.links[0]);
    b.click("Load");
    b.key(Key::Enter);
    b.until_device(|s| s.inputs[0].gain == 20.0 && !s.links[0]);
    b.until(|b| b.app().value(&EVO8, (Channel::Input(0), Control::Gain)) == 20.0);
    b.until_level(1, 0, -14); // centered again: -10 - 3
}

#[test]
fn settings_dialog() {
    let mut b = Bench::new(&EVO8);
    b.click("Settings");
    assert!(
        b.ui.query_by_label("Load default preset on login")
            .is_some()
    );
    b.click("Load default preset when the app opens");
    assert!(!b.app().store.settings().load_on_open);
    b.key(Key::Escape);
    b.ui.run_steps(3);
    assert!(b.app().dialog.is_none());
}

#[test]
fn default_preset_loads_on_open_unless_turned_off() {
    for on in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let store = Store(dir.path().into());
        let preset = r#"{"input1": {"gain": 33.0}}"#;
        std::fs::create_dir_all(store.dir(&EVO8)).unwrap();
        std::fs::write(store.default_preset(&EVO8), preset).unwrap();
        store.save_settings(&Settings { load_on_open: on }).unwrap();
        let mem = MemTransport::demo(&EVO8);
        let mut backend = Some(Backend::memory(&EVO8, mem.clone(), store));
        let show = move |ui: &mut Ui, app: &mut Option<App>| {
            let app =
                app.get_or_insert_with(|| App::new(ui.ctx(), backend.take().unwrap(), None, true));
            app.show(ui);
        };
        let mut ui = Harness::builder()
            .with_size(WINDOW)
            .build_ui_state(show, None);
        let gain = || {
            Controller::new(&EVO8, Box::new(mem.clone()))
                .status()
                .unwrap()
                .inputs[0]
                .gain
        };
        let limit = Instant::now() + Duration::from_secs(2);
        while Instant::now() < limit && gain() != 33.0 {
            std::thread::sleep(Duration::from_millis(5));
            ui.step();
        }
        assert_eq!(gain() == 33.0, on);
        ui.get_by_label("Settings").click();
        ui.run_steps(3);
        // Demo mode: no autostart.
        assert!(ui.query_by_label("Load default preset on login").is_none());
    }
}

#[test]
fn unplugging_shows_the_problem_and_recovers() {
    let mut b = Bench::new(&EVO8);
    b.mem.0.lock().unwrap().fail = Some(libc::ENODEV);
    b.until(|b| !b.app().is_ready());
    b.ui.run_steps(2);
    assert!(b.ui.query_by_label("EVO 8 not found").is_some());
    b.mem.0.lock().unwrap().fail = None;
    b.until(|b| b.app().is_ready());
}

#[test]
fn smartgain_from_the_header() {
    let mut b = Bench::new(&EVO8);
    b.click("Smartgain");
    b.click("Smartgain input 1");
    b.click("Smartgain input 2");
    b.click("Start");
    b.until_device(|s| s.smartgain.as_ref().unwrap().phase == Phase::Listening);
    b.until(|b| {
        b.app()
            .toast
            .as_ref()
            .is_some_and(|t| t.0.starts_with("Smartgain done"))
    });
    let s = b.device();
    assert_eq!(
        (s.inputs[0].gain, s.inputs[1].gain, s.inputs[2].gain),
        (24.0, 24.0, 20.0)
    );
}

#[test]
fn smartgain_failure_waits_for_ok() {
    let mut b = Bench::new(&EVO8);
    b.click("Smartgain");
    b.click("Smartgain input 4"); // silent in the demo
    b.click("Start");
    b.until(|b| b.app().smartgain_phase() == Phase::Failed);
    b.ui.run_steps(2);
    b.click("OK");
    b.until_device(|s| s.smartgain.as_ref().unwrap().phase == Phase::Idle);
    assert_eq!(b.device().inputs[3].gain, -8.0);
}

#[test]
fn sample_rate() {
    let mut b = Bench::new(&EVO4);
    b.until(|b| b.app().rate.is_some());
    b.ui.run_steps(2);
    b.click("Rate");
    b.click("96 kHz");
    b.until(|b| b.app().rate.unwrap().running == Some(96000));
    b.click("Quantum");
    b.click("256");
    b.until(|b| b.app().rate.unwrap().quantum == Some(256));
}

#[test]
fn hides_pipewire_controls_without_pipewire() {
    let mut b = Bench::new(&EVO4);
    b.until(|b| b.app().is_ready());
    b.ui.state_mut().as_mut().unwrap().rate = None;
    b.ui.run_steps(2);
    assert!(b.ui.query_by_label("Rate").is_none());
    assert!(b.ui.query_by_label("Quantum").is_none());
}

#[test]
fn everything_fits_in_the_default_window() {
    for spec in [&EVO4, &EVO8] {
        for mixer in [None, Some(Mixer::new(spec))] {
            let mut b = Bench::with(spec, mixer);
            b.ui.run_steps(3);
            let left = b.ui.get_by_label("Computer 1|2 pan R value").rect();
            let right = b.ui.get_by_label("Computer 3|4 pan L value").rect();
            assert!(left.max.x < right.min.x, "{left} {right}");
            let output = Channel::Output(spec.num_output_pairs - 1).title();
            let input = format!("Input {}", spec.num_inputs);
            for label in [format!("{output} mute"), format!("{input} solo")] {
                let rect = b.ui.get_by_label(&label).rect();
                let limit = pos2(WINDOW[0], WINDOW[1] - 48.0); // footer
                assert!(
                    rect.max.x <= limit.x && rect.max.y <= limit.y,
                    "{label}: {rect}"
                );
            }
        }
    }
}
