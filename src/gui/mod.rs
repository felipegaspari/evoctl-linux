//! Graphical interface.

mod keys;
mod widgets;

use std::time::Duration;

use eframe::egui::{
    self, Align, Button, CentralPanel, Color32, ComboBox, Context, Frame, Key, Layout, Margin,
    Modal, Panel, Rect, RichText, ScrollArea, TextEdit, Ui, UiBuilder, pos2, vec2,
};

use crate::backend::{Backend, Problem};
use crate::config::{Mixer, Store, Strip, autostart_enabled, set_autostart};
use crate::controller::{Phase, Smartgain, Status};
use crate::device::{DeviceSpec, MIX_MAX, MIX_MIN, Target, VOL_MAX, VOL_MIN, pair_label};
use crate::rate::{self, QUANTUMS, RATES, Rate};
use crate::worker::{Cmd, Event, Worker};
use widgets::{AMBER, BG, BLUE, CYAN, Fader, GREEN, LINE, Meter, RED, TEXT, Unit, WEAK, weak};

type Spec = &'static DeviceSpec;

pub const WINDOW: [f32; 2] = [1120.0, 700.0];

/// A column of the screen.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Channel {
    Input(usize),
    /// Stereo-linked inputs.
    Pair(usize),
    Computer(usize),
    Output(usize),
    Monitor,
}

/// An adjustable value of a channel.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Control {
    Gain,
    Pan,
    PanL,
    PanR,
    /// Fader: level in the mix, output volume or monitor blend.
    Level,
}

type Selection = (Channel, Control);

enum Dialog {
    Save { name: String, fresh: bool },
    Load { cursor: usize },
}

enum Link {
    Searching,
    Down(Problem),
    Up(Spec),
}

pub struct App {
    worker: Option<Worker>,
    store: Store,
    demo: bool,
    devices: Vec<Spec>,
    link: Link,
    status: Option<Status>,
    mixer: Mixer,
    /// The mixer is write-only: levels are a guess until something is saved.
    mixer_guess: bool,
    /// One per mixer input, empty if the device has none.
    meters: Vec<Meter>,
    /// Mix on screen.
    mix: usize,
    sel: Selection,
    /// Value being typed for the selected control.
    dial: String,
    dialog: Option<Dialog>,
    toast: Option<(String, bool, f64)>,
    /// Inputs chosen for Smartgain, before starting it.
    pick: Option<Vec<bool>>,
    /// `None`: PipeWire is not available.
    rate: Option<Rate>,
    /// True once the default preset has been checked on startup.
    loaded_startup: bool,
}

impl Channel {
    fn controls(self) -> &'static [Control] {
        use Control::{Gain, Level, Pan, PanL, PanR};
        match self {
            Self::Input(_) => &[Gain, Pan, Level],
            Self::Pair(_) => &[Gain, PanL, PanR, Level],
            Self::Computer(_) => &[PanL, PanR, Level],
            Self::Output(_) | Self::Monitor => &[Level],
        }
    }

    fn title(self) -> String {
        match self {
            Self::Input(i) => format!("Input {}", i + 1),
            Self::Pair(p) => format!("Input {}", pair_label(p)),
            Self::Computer(i) => format!("Computer {}", pair_label(i)),
            Self::Output(i) => format!("Output {}", pair_label(i)),
            Self::Monitor => "Monitor mix".into(),
        }
    }

    fn color(self) -> Color32 {
        match self {
            Self::Input(_) | Self::Pair(_) => BLUE,
            Self::Computer(_) => CYAN,
            Self::Output(_) | Self::Monitor => GREEN,
        }
    }
}

impl Control {
    fn label(self) -> &'static str {
        match self {
            Self::Gain => "gain",
            Self::Pan => "pan",
            Self::PanL => "pan L",
            Self::PanR => "pan R",
            Self::Level => "level",
        }
    }
}

/// (min, max, step, unit)
fn scale(spec: Spec, (channel, control): Selection) -> (f64, f64, f64, Unit) {
    match (channel, control) {
        (_, Control::Gain) => (spec.gain_min, spec.gain_max, 1.0, Unit::Db),
        (Channel::Output(_), _) => (VOL_MIN, VOL_MAX, 1.0, Unit::Db),
        (Channel::Monitor, _) => (0.0, 100.0, 1.0, Unit::Percent),
        (_, Control::Level) => (MIX_MIN, MIX_MAX, 1.0, Unit::MixDb),
        _ => (-100.0, 100.0, 5.0, Unit::Pan),
    }
}

impl App {
    pub fn new(ctx: &Context, backend: Backend, wanted: Option<Spec>, demo: bool) -> Self {
        widgets::apply_theme(ctx);
        let store = backend.store.clone();
        let repaint = ctx.clone();
        let worker = Worker::spawn(backend, wanted, move || repaint.request_repaint());
        Self {
            worker: Some(worker),
            store,
            demo,
            devices: Vec::new(),
            link: Link::Searching,
            status: None,
            mixer: Mixer {
                mixes: Vec::new(),
                follow: false,
            },
            mixer_guess: false,
            meters: Vec::new(),
            mix: 0,
            sel: (Channel::Input(0), Control::Gain),
            dial: String::new(),
            dialog: None,
            toast: None,
            pick: None,
            rate: None,
            loaded_startup: false,
        }
    }

    /// True once live values are on screen.
    pub fn is_ready(&self) -> bool {
        self.status.is_some()
    }

    fn spec(&self) -> Option<Spec> {
        match self.link {
            Link::Up(spec) => Some(spec),
            _ => None,
        }
    }

    fn send(&mut self, cmd: Cmd) {
        if let Some(worker) = &mut self.worker {
            worker.send(cmd);
        }
    }

    fn receive(&mut self, now: f64) {
        while let Some(event) = self.worker.as_ref().and_then(Worker::poll) {
            match event {
                Event::Devices(devices) => self.devices = devices,
                Event::Connected(spec) => {
                    self.link = Link::Up(spec);
                    self.status = None;
                    self.mixer = Mixer::new(spec);
                    self.meters.clear();
                    self.mix = 0;
                    self.sel = (Channel::Input(0), Control::Gain);
                    self.dial.clear();
                    self.pick = None;
                    if !self.loaded_startup {
                        self.loaded_startup = true;
                        let default = self.store.default_preset(spec);
                        if default.exists() {
                            self.send(Cmd::Load(default));
                        }
                    }
                }
                Event::Disconnected(problem) => {
                    self.link = Link::Down(problem);
                    self.status = None;
                    self.dialog = None;
                    self.dial.clear();
                }
                // Older readings would make a moving slider jump back.
                Event::Status { seq, status } => {
                    if self.worker.as_ref().is_some_and(|w| w.seq == seq) {
                        let was = self.smartgain().map(|s| s.phase);
                        if let Some(sg) = &status.smartgain
                            && sg.phase == Phase::Done
                            && was != Some(Phase::Done)
                        {
                            let set: Vec<_> = (0..sg.inputs.len())
                                .filter(|i| sg.inputs[*i])
                                .map(|i| {
                                    format!("Input {} {:+.0} dB", i + 1, status.inputs[i].gain)
                                })
                                .collect();
                            self.notify(format!("Smartgain done: {}", set.join(", ")), false, now);
                        }
                        self.status = Some(status);
                    }
                }
                Event::Mixer(mixer) => {
                    self.mixer_guess = mixer.is_none();
                    if let Some(spec) = self.spec() {
                        self.mixer = mixer.unwrap_or_else(|| Mixer::new(spec));
                    }
                    if self.mixer.follow {
                        self.mix = 0;
                    }
                }
                Event::NoMeters => self.meters.clear(),
                Event::Rate(rate) => self.rate = rate,
                Event::Message { text, error } => self.notify(text, error, now),
            }
        }
        self.fix_selection();
    }

    fn update_meters(&mut self, ctx: &Context) {
        let peaks = self.worker.as_ref().map(Worker::take_peaks);
        let peaks = peaks.unwrap_or_default();
        if !peaks.is_empty() {
            self.meters.resize(peaks.len(), Meter::new());
        }
        let seconds = ctx.input(|i| f64::from(i.unstable_dt));
        for (i, meter) in self.meters.iter_mut().enumerate() {
            meter.update(peaks.get(i).copied().unwrap_or(Meter::MIN), seconds);
        }
        if self.meters.iter().any(|m| m.level > Meter::MIN) {
            ctx.request_repaint_after(Duration::from_millis(33));
        }
    }

    /// Meters of the source channels behind a column.
    fn show_meters(&mut self, ui: &mut Ui, spec: Spec, channel: Channel) {
        let sources = match channel {
            Channel::Input(i) => i..i + 1,
            Channel::Pair(p) => p * 2..p * 2 + 2,
            Channel::Computer(i) => spec.num_inputs + i * 2..spec.num_inputs + i * 2 + 2,
            Channel::Output(_) | Channel::Monitor => return,
        };
        let name = format!("{} meter", channel.title());
        let muted = self.is_muted(channel);
        let Some(bars) = self.meters.get_mut(sources) else {
            return;
        };
        if widgets::meters(ui, &name, bars, muted) {
            bars.iter_mut().for_each(|m| m.clip = false);
        }
    }

    fn notify(&mut self, text: impl Into<String>, error: bool, now: f64) {
        let until = now + if error { 8.0 } else { 4.0 };
        self.toast = Some((text.into(), error, until));
    }

    // -- values --

    fn is_linked(&self, pair: usize) -> bool {
        let status = self.status.as_ref();
        status.is_some_and(|s| s.links.get(pair).is_some_and(|on| *on))
    }

    /// Mixer columns: inputs or linked pairs, then computer playback.
    fn strips(&self, spec: Spec) -> Vec<Channel> {
        let mut strips = Vec::new();
        for pair in 0..spec.num_inputs / 2 {
            if self.is_linked(pair) {
                strips.push(Channel::Pair(pair));
            } else {
                strips.extend([pair * 2, pair * 2 + 1].map(Channel::Input));
            }
        }
        strips.extend((0..spec.mixer_sources()).map(Channel::Computer));
        strips
    }

    /// Every column, left to right.
    fn channels(&self, spec: Spec) -> Vec<Channel> {
        let mut all = self.strips(spec);
        all.extend((0..spec.num_output_pairs).map(Channel::Output));
        all.extend(spec.has_monitor.then_some(Channel::Monitor));
        all
    }

    /// Linking replaces columns: keep the selection on the same input.
    fn fix_selection(&mut self) {
        let (channel, control) = self.sel;
        let channel = match channel {
            Channel::Input(i) if self.is_linked(i / 2) => Channel::Pair(i / 2),
            Channel::Pair(p) if self.is_ready() && !self.is_linked(p) => Channel::Input(p * 2),
            _ => return,
        };
        self.dial.clear();
        self.select(channel, control);
    }

    /// Keeps `control` if the channel has it.
    fn select(&mut self, channel: Channel, control: Control) {
        let controls = channel.controls();
        let is_pan = |c: &Control| !matches!(c, Control::Gain | Control::Level);
        let same = controls.iter().find(|c| **c == control);
        let similar = controls.iter().find(|c| is_pan(c) && is_pan(&control));
        self.sel = (channel, *same.or(similar).unwrap_or(&Control::Level));
    }

    /// Mixer channels behind a column.
    fn mixer_channels(spec: Spec, channel: Channel) -> Vec<usize> {
        match channel {
            Channel::Input(i) => vec![i],
            Channel::Pair(p) => vec![p * 2, p * 2 + 1],
            Channel::Computer(i) => vec![spec.num_inputs + i],
            Channel::Output(_) | Channel::Monitor => vec![],
        }
    }

    /// Mixer channel and index in its `pans`.
    fn pan_at(spec: Spec, (channel, control): Selection) -> (usize, usize) {
        let side = usize::from(control == Control::PanR);
        match channel {
            Channel::Pair(p) => (p * 2 + side, 0),
            _ => (Self::mixer_channels(spec, channel)[0], side),
        }
    }

    fn strip(&self, spec: Spec, channel: Channel) -> &Strip {
        &self.mixer.mixes[self.mix][Self::mixer_channels(spec, channel)[0]]
    }

    fn value(&self, spec: Spec, sel: Selection) -> f64 {
        let Some(status) = &self.status else {
            return 0.0;
        };
        match sel {
            (Channel::Input(i), Control::Gain) => status.inputs[i].gain,
            (Channel::Pair(p), Control::Gain) => status.inputs[p * 2].gain,
            (Channel::Output(i), _) => status.outputs[i].volume,
            (Channel::Monitor, _) => status.monitor.unwrap_or(0) as f64,
            (channel, Control::Level) => self.strip(spec, channel).volume,
            _ => {
                let (ch, side) = Self::pan_at(spec, sel);
                self.mixer.mixes[self.mix][ch].pans[side]
            }
        }
    }

    fn set_value(&mut self, spec: Spec, sel: Selection, value: f64) {
        let (lo, hi, _, _) = scale(spec, sel);
        let value = value.clamp(lo, hi) + 0.0;
        let Some(status) = &mut self.status else {
            return;
        };
        let cmd = match sel {
            (Channel::Input(i), Control::Gain) => {
                status.inputs[i].gain = value;
                Cmd::Gain(i, value)
            }
            (Channel::Pair(p), Control::Gain) => {
                // The device copies it to the other input.
                status.inputs[p * 2].gain = value;
                status.inputs[p * 2 + 1].gain = value;
                Cmd::Gain(p * 2, value)
            }
            (Channel::Output(i), _) => {
                status.outputs[i].volume = value;
                Cmd::Volume(i, value)
            }
            (Channel::Monitor, _) => {
                let value = value.round() as i64;
                status.monitor = Some(value);
                Cmd::Monitor(value)
            }
            (channel, Control::Level) => {
                return self.edit_strips(spec, channel, |s| s.volume = value);
            }
            _ => {
                let (ch, side) = Self::pan_at(spec, sel);
                self.mixer.mixes[self.mix][ch].pans[side] = value;
                Cmd::Mixer(self.mixer.clone())
            }
        };
        self.send(cmd);
    }

    fn edit_strips(&mut self, spec: Spec, channel: Channel, edit: impl Fn(&mut Strip)) {
        for ch in Self::mixer_channels(spec, channel) {
            edit(&mut self.mixer.mixes[self.mix][ch]);
        }
        self.send(Cmd::Mixer(self.mixer.clone()));
    }

    /// Input or output mute, not the one in the mix.
    fn is_muted(&self, channel: Channel) -> bool {
        let Some(status) = &self.status else {
            return false;
        };
        match channel {
            Channel::Input(i) => status.inputs[i].mute,
            Channel::Pair(p) => status.inputs[p * 2].mute,
            Channel::Output(i) => status.outputs[i].mute,
            _ => false,
        }
    }

    fn toggle_mute(&mut self, channel: Channel) {
        let on = !self.is_muted(channel);
        let Some(status) = &mut self.status else {
            return;
        };
        let target = match channel {
            Channel::Input(i) => Target::Input(i),
            Channel::Pair(p) => {
                status.inputs[p * 2 + 1].mute = on;
                Target::Input(p * 2)
            }
            Channel::Output(i) => Target::Output(i),
            _ => return,
        };
        *status.mute_mut(target) = on;
        self.send(Cmd::Mute(target, on));
    }

    fn toggle_mix_mute(&mut self, spec: Spec, channel: Channel) {
        let on = !self.strip(spec, channel).mute;
        self.edit_strips(spec, channel, |s| s.mute = on);
    }

    fn toggle_solo(&mut self, spec: Spec, channel: Channel) {
        let on = !self.strip(spec, channel).solo;
        self.edit_strips(spec, channel, |s| s.solo = on);
    }

    fn toggle_phantom(&mut self, input: usize) {
        if let Some(status) = &mut self.status {
            let phantom = &mut status.inputs[input].phantom;
            *phantom = !*phantom;
            let on = *phantom;
            self.send(Cmd::Phantom(input, on));
        }
    }

    fn toggle_link(&mut self, pair: usize) {
        let on = !self.is_linked(pair);
        let Some(status) = &mut self.status else {
            return;
        };
        status.links[pair] = on;
        if on {
            let odd = &status.inputs[pair * 2];
            let (gain, mute) = (odd.gain, odd.mute);
            let even = &mut status.inputs[pair * 2 + 1];
            (even.gain, even.mute) = (gain, mute);
        }
        self.send(Cmd::Link(pair, on));
        // Unknown levels stay as they are.
        if !self.mixer_guess {
            self.mixer.link(pair, on);
            self.send(Cmd::Mixer(self.mixer.clone()));
        }
        self.fix_selection();
    }

    fn toggle_follow(&mut self) {
        self.mixer.follow = !self.mixer.follow;
        self.mix = 0;
        self.send(Cmd::Mixer(self.mixer.clone()));
    }

    fn smartgain(&self) -> Option<&Smartgain> {
        self.status.as_ref()?.smartgain.as_ref()
    }

    fn smartgain_phase(&self) -> Phase {
        self.smartgain().map_or(Phase::Idle, |s| s.phase)
    }

    /// Chosen for Smartgain, or being set by it.
    fn in_smartgain(&self, input: usize) -> bool {
        let listening = self.smartgain_phase() == Phase::Listening
            && self.smartgain().is_some_and(|s| s.inputs[input]);
        listening || self.pick.as_ref().is_some_and(|p| p[input])
    }

    /// Inputs behind a column, for Smartgain and 48V.
    fn inputs_of(channel: Channel) -> Vec<usize> {
        match channel {
            Channel::Input(i) => vec![i],
            Channel::Pair(p) => vec![p * 2, p * 2 + 1],
            _ => vec![],
        }
    }

    fn start_smartgain(&mut self, inputs: Vec<usize>) {
        self.pick = None;
        if inputs.is_empty() {
            return;
        }
        if let Some(status) = &mut self.status {
            let mut chosen = vec![false; status.inputs.len()];
            inputs.iter().for_each(|i| chosen[*i] = true);
            status.smartgain = Some(Smartgain {
                phase: Phase::Listening,
                inputs: chosen,
            });
        }
        self.send(Cmd::Smartgain(inputs));
    }

    fn stop_smartgain(&mut self) {
        if let Some(sg) = self.status.as_mut().and_then(|s| s.smartgain.as_mut()) {
            *sg = Smartgain {
                phase: Phase::Idle,
                inputs: vec![false; sg.inputs.len()],
            };
        }
        self.send(Cmd::StopSmartgain);
    }

    // -- layout --

    pub fn show(&mut self, ui: &mut Ui) {
        let now = ui.input(|i| i.time);
        self.receive(now);
        self.update_meters(ui.ctx());
        self.handle_keys(ui.ctx(), now);

        let bar = Frame::new()
            .fill(BG)
            .inner_margin(Margin::symmetric(20, 12));
        Panel::top("header")
            .frame(bar)
            .show_separator_line(false)
            .show(ui, |ui| self.header(ui));
        Panel::bottom("footer")
            .frame(bar)
            .show_separator_line(false)
            .show(ui, |ui| self.footer(ui, now));
        let body = Frame::new().fill(BG).inner_margin(Margin::symmetric(20, 0));
        CentralPanel::default()
            .frame(body)
            .show(ui, |ui| match &self.link {
                Link::Up(spec) if self.is_ready() => {
                    let spec = *spec;
                    if self.mixer_guess {
                        self.guess_notice(ui);
                    }
                    let size = ui.available_size().max(vec2(960.0, 460.0));
                    ScrollArea::both().show(ui, |ui| {
                        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                        self.desk(ui, spec, rect);
                    });
                }
                Link::Down(problem) => {
                    let problem = problem.clone();
                    self.problem(ui, &problem);
                }
                _ => {
                    ui.centered_and_justified(|ui| ui.spinner());
                }
            });
        self.dialog(ui.ctx());
    }

    fn header(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.set_min_height(36.0);
            if let Some(spec) = self.spec().filter(|_| self.is_ready())
                && !self.smartgain_bar(ui, spec)
            {
                self.mix_picker(ui, spec);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let ready = self.is_ready();
                if ui.add_enabled(ready, Button::new("Load")).clicked() {
                    self.open_load();
                }
                if ui.add_enabled(ready, Button::new("Save")).clicked() {
                    self.open_save();
                }
                ui.add_space(8.0);
                if ready {
                    self.rate_picker(ui);
                }
                if let Some(spec) = self.spec().filter(|s| ready && s.has_smartgain) {
                    let idle = self.smartgain_phase() == Phase::Idle && self.pick.is_none();
                    let button = ui.add_enabled(idle, Button::new("Smartgain"));
                    let button = button.on_hover_text("Set the gain of inputs automatically.");
                    if button.clicked() {
                        let mut pick = vec![false; spec.num_inputs];
                        Self::inputs_of(self.sel.0)
                            .into_iter()
                            .for_each(|i| pick[i] = true);
                        self.pick = Some(pick);
                    }
                }
                ui.add_space(8.0);
                self.device_picker(ui);
                if self.demo {
                    ui.label(RichText::new("DEMO").color(AMBER).strong());
                }
            });
        });
    }

    fn mix_picker(&mut self, ui: &mut Ui, spec: Spec) {
        if spec.num_output_pairs == 1 {
            // On EVO 4 the mixer only feeds loopback.
            ui.label(RichText::new("Loopback mix").strong().size(15.0));
            return;
        }
        ui.label(weak("Mix for"));
        let labels: Vec<_> = (0..spec.num_output_pairs)
            .map(|i| Channel::Output(i).title())
            .collect();
        if self.mixer.follow {
            widgets::segments(ui, &[labels.join(" and ")], 0, TEXT);
        } else if let Some(m) = widgets::segments(ui, &labels, self.mix, TEXT) {
            self.mix = m;
            self.dial.clear();
        }
        let mut follow = self.mixer.follow;
        let same = ui.add_enabled(
            !self.mixer_guess,
            egui::Checkbox::new(&mut follow, "3|4 same as 1|2"),
        );
        let same = same.on_hover_text("Both outputs play one mix. 3|4 keeps its own for later.");
        if same.changed() {
            self.toggle_follow();
        }
    }

    /// Replaces the mix picker while Smartgain is in use. False if it is not.
    fn smartgain_bar(&mut self, ui: &mut Ui, spec: Spec) -> bool {
        let phase = self.smartgain_phase();
        let title = RichText::new("Smartgain").strong().size(15.0).color(AMBER);
        match (phase, self.pick.clone()) {
            (Phase::Idle | Phase::Done, None) => return false,
            (Phase::Idle | Phase::Done, Some(mut pick)) => {
                ui.label(title);
                ui.label(weak("Inputs"));
                for i in 0..spec.num_inputs {
                    let name = format!("Smartgain input {}", i + 1);
                    if widgets::toggle(ui, 30.0, &(i + 1).to_string(), &name, pick[i], AMBER) {
                        let on = !pick[i];
                        pick[i] = on;
                        if self.is_linked(i / 2) {
                            pick[i ^ 1] = on;
                        }
                    }
                }
                let chosen: Vec<_> = (0..pick.len()).filter(|i| pick[*i]).collect();
                self.pick = Some(pick);
                let start = ui.add_enabled(!chosen.is_empty(), Button::new("Start"));
                if start.clicked() {
                    self.start_smartgain(chosen);
                } else if ui.button("Cancel").clicked() {
                    self.pick = None;
                }
            }
            (Phase::Choosing, _) => {
                ui.label(title);
                ui.label("Choose inputs on the device, then press Smartgain there.");
                if ui.button("Cancel").clicked() {
                    self.stop_smartgain();
                }
            }
            (Phase::Listening, _) => {
                ui.label(title);
                ui.spinner();
                ui.label("Listening: play or sing the loudest part.");
                if ui.button("Cancel").clicked() {
                    self.stop_smartgain();
                }
            }
            (Phase::Failed, _) => {
                ui.label(title);
                let text = "Not enough signal. Check the cable, and 48V for condenser mics.";
                ui.label(RichText::new(text).color(RED));
                if ui.button("OK").clicked() {
                    self.stop_smartgain();
                }
            }
        }
        true
    }

    fn rate_picker(&mut self, ui: &mut Ui) {
        let Some(rate) = self.rate else {
            return;
        };
        let q_text = match rate.quantum {
            Some(q) => q.to_string(),
            None => "Auto".into(),
        };
        let mut q_choice = None;
        let q_combo = ComboBox::from_label("Quantum")
            .selected_text(q_text)
            .width(64.0)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(rate.quantum.is_none(), "Auto")
                    .clicked()
                {
                    q_choice = Some(None);
                }
                for q in QUANTUMS {
                    let on = rate.quantum == Some(q);
                    if ui.selectable_label(on, q.to_string()).clicked() {
                        q_choice = Some(Some(q));
                    }
                }
            });
        q_combo.response.on_hover_text(
            "PipeWire buffer size in samples. Lower = less latency. Auto: apps choose.",
        );
        if let Some(q) = q_choice {
            self.rate = Some(Rate { quantum: q, ..rate });
            self.send(Cmd::Quantum(q));
        }

        let text = match rate {
            Rate {
                forced: Some(r), ..
            } => rate::label(r),
            Rate {
                running: Some(r), ..
            } => format!("Auto ({})", rate::label(r)),
            _ => "Auto".into(),
        };
        let mut choice = None;
        let combo = ComboBox::from_label("Rate")
            .selected_text(text)
            .show_ui(ui, |ui| {
                if ui.selectable_label(rate.forced.is_none(), "Auto").clicked() {
                    choice = Some(None);
                }
                for r in RATES {
                    let on = rate.forced == Some(r);
                    if ui.selectable_label(on, rate::label(r)).clicked() {
                        choice = Some(Some(r));
                    }
                }
            });
        combo.response.on_hover_text(
            "Sample rate, through PipeWire. Applies when audio starts. Auto: apps choose.",
        );
        if let Some(r) = choice {
            self.rate = Some(Rate { forced: r, ..rate });
            self.send(Cmd::Rate(r));
        }
    }

    fn device_picker(&mut self, ui: &mut Ui) {
        let spec = self.spec();
        let name = spec.map_or("Not connected", |s| s.display_name);
        if self.devices.len() > 1 {
            let mut choice = None;
            ComboBox::from_id_salt("device")
                .selected_text(name)
                .show_ui(ui, |ui| {
                    for &d in &self.devices {
                        if ui
                            .selectable_label(spec == Some(d), d.display_name)
                            .clicked()
                        {
                            choice = Some(d);
                        }
                    }
                });
            if let Some(d) = choice {
                self.send(Cmd::Select(d));
            }
        } else {
            ui.label(RichText::new(name).strong());
        }
        let (rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), egui::Sense::hover());
        let color = if spec.is_some() { GREEN } else { RED };
        ui.painter().circle_filled(rect.center(), 4.0, color);
    }

    fn footer(&mut self, ui: &mut Ui, now: f64) {
        ui.horizontal(|ui| {
            ui.set_min_height(24.0);
            if self.toast.as_ref().is_some_and(|t| t.2 <= now) {
                self.toast = None;
            }
            if !self.dial.is_empty() {
                ui.label(RichText::new(&self.dial).color(AMBER).monospace().strong());
                ui.label(weak("Enter set   Esc cancel"));
            } else if let Some((text, error, until)) = &self.toast {
                ui.label(RichText::new(text).color(if *error { RED } else { TEXT }));
                let left = Duration::from_secs_f64((until - now).max(0.0));
                ui.ctx().request_repaint_after(left);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let two_mixes = self.spec().is_some_and(|s| s.num_output_pairs > 1);
                let tab = if two_mixes { "   Tab mix" } else { "" };
                let smart_ok = self.spec().is_some_and(|s| s.has_smartgain);
                let smart = if smart_ok { "   g Smartgain" } else { "" };
                let hints = format!(
                    "arrows move   [ ] {{ }} adjust   0-9 type   m mute   s solo   P 48V{smart}{tab}"
                );
                if self.is_ready() {
                    ui.label(weak(hints).size(12.0));
                }
            });
        });
    }

    fn problem(&mut self, ui: &mut Ui, problem: &Problem) {
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.32);
            ui.label(RichText::new(problem.title()).size(22.0).strong());
            let hint = match problem {
                Problem::Choose(_) => "Select one to control.".into(),
                _ => problem.hint(),
            };
            ui.label(weak(hint).size(15.0));
            ui.add_space(8.0);
            for d in self.devices.clone() {
                let retry = matches!(problem, Problem::Permission(s) if *s == d);
                if !retry && ui.button(format!("Use {}", d.display_name)).clicked() {
                    self.send(Cmd::Select(d));
                }
            }
        });
    }

    /// Mixer channels on the left, outputs on the right.
    fn desk(&mut self, ui: &mut Ui, spec: Spec, rect: Rect) {
        const GAP: f32 = 8.0;
        const SIDE: f32 = 232.0;
        const TITLES: f32 = 30.0;
        let count = spec.mixer_channels() as f32;
        let width = (rect.width() - SIDE - GAP * (count + 1.0)) / count;
        let mut x = rect.left();
        let top = rect.top() + TITLES;
        let mut column = |units: f32, wide: f32| {
            let w = width * units + GAP * (units - 1.0) + wide;
            let r = Rect::from_min_max(pos2(x, top), pos2(x + w, rect.bottom()));
            x += w + GAP;
            r
        };
        let header = |r: Rect| Rect::from_min_max(pos2(r.left(), rect.top()), r.right_top());

        for channel in self.strips(spec) {
            let is_pair = matches!(channel, Channel::Pair(_));
            let r = column(if is_pair { 2.0 } else { 1.0 }, 0.0);
            match channel {
                Channel::Pair(p) => self.link_button(ui, p, header(r)),
                // Between both inputs.
                Channel::Input(i) if i % 2 == 0 => {
                    let mut both = header(r);
                    both.max.x += width + GAP;
                    self.link_button(ui, i / 2, both);
                }
                Channel::Computer(0) => section(ui, header(r), "Playback"),
                _ => {}
            }
            self.strip_card(ui, spec, channel, r);
        }
        let side = Rect::from_min_max(pos2(x + GAP, top), rect.right_bottom());
        section(ui, header(side), "Speakers and headphones");
        self.side(ui, spec, side);
    }

    fn link_button(&mut self, ui: &mut Ui, pair: usize, rect: Rect) {
        let on = self.is_linked(pair);
        let label = pair_label(pair).replace('|', "+");
        let text = if on {
            format!("Linked {label}")
        } else {
            format!("Link {label}")
        };
        let y = rect.center().y - 2.0;
        let color = if on { BLUE } else { LINE };
        let stroke = egui::Stroke::new(1.0, color);
        let (l, r) = (rect.left() + 12.0, rect.right() - 12.0);
        let elbows = [pos2(l, y + 9.0), pos2(l, y), pos2(r, y), pos2(r, y + 9.0)];
        ui.painter().add(egui::Shape::line(elbows.to_vec(), stroke));
        let button = Rect::from_center_size(pos2(rect.center().x, y), vec2(92.0, 24.0));
        ui.painter()
            .rect_filled(button.expand2(vec2(6.0, 0.0)), 0.0, BG);
        let clicked = at(ui, button, |ui| {
            widgets::toggle(ui, 92.0, &text, &format!("Link {label}"), on, BLUE)
        });
        if clicked {
            self.toggle_link(pair);
        }
    }

    fn strip_card(&mut self, ui: &mut Ui, spec: Spec, channel: Channel, rect: Rect) {
        let selected = (self.sel.0 == channel).then_some(channel.color());
        if widgets::card(ui, rect, selected) {
            self.pick(channel, self.sel.1);
        }
        let zones = Zones::new(rect);
        let title = channel.title();
        at(ui, zones.title, |ui| {
            ui.label(RichText::new(&title).strong().size(14.0));
        });

        // What is recorded.
        match channel {
            Channel::Computer(i) => {
                let text = match i {
                    0 => "Default: music, videos, calls...",
                    _ if i < spec.num_output_pairs => "Apps you send to outputs 3|4.",
                    _ => "Apps you send to the loopback channels.",
                };
                at(ui, zones.input, |ui| {
                    ui.label(weak(text).size(12.0));
                });
                // Level with those of the inputs.
                let mut meters = zones.input;
                meters.min.y += 54.0;
                at(ui, meters, |ui| self.show_meters(ui, spec, channel));
            }
            _ => at(ui, zones.input, |ui| self.input_zone(ui, spec, channel)),
        }
        let line = egui::Stroke::new(1.0, LINE);
        ui.painter()
            .hline(rect.x_range(), zones.input.bottom() + 5.0, line);

        // What is heard.
        at(ui, zones.pan, |ui| self.pan_zone(ui, spec, channel));
        let strip = self.strip(spec, channel);
        let (mute, solo) = (strip.mute, strip.solo);
        let ch = Self::mixer_channels(spec, channel)[0];
        let color = if mute {
            RED
        } else if self.mixer.is_soloed_out((self.mix, ch)) {
            WEAK.gamma_multiply(0.5)
        } else {
            channel.color()
        };
        self.fader_zone(ui, spec, channel, color, &zones);
        at(ui, zones.buttons, |ui| {
            ui.horizontal(|ui| {
                let width = (ui.available_width() - 8.0) / 2.0;
                if widgets::toggle(ui, width, "M", &format!("{title} mix mute"), mute, RED) {
                    self.toggle_mix_mute(spec, channel);
                }
                ui.add_enabled_ui(!self.mixer_guess, |ui| {
                    if widgets::toggle(ui, width, "S", &format!("{title} solo"), solo, AMBER) {
                        self.toggle_solo(spec, channel);
                    }
                });
            });
        });
    }

    /// Selects by mouse.
    fn pick(&mut self, channel: Channel, control: Control) {
        if self.dialog.is_none() {
            self.select(channel, control);
            self.dial.clear();
        }
    }

    fn label_color(&self, sel: Selection) -> Color32 {
        if self.sel == sel { sel.0.color() } else { WEAK }
    }

    fn input_zone(&mut self, ui: &mut Ui, spec: Spec, channel: Channel) {
        let sel = (channel, Control::Gain);
        if widgets::pressed(ui, ui.max_rect()) {
            self.pick(channel, Control::Gain);
        }
        let title = channel.title();
        let name = format!("{title} gain");
        let (lo, hi, step, unit) = scale(spec, sel);
        let mut value = self.value(spec, sel);
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Gain")
                    .size(12.5)
                    .color(self.label_color(sel)),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                changed |= widgets::value_box(ui, 60.0, &mut value, lo..=hi, step, unit, &name);
            });
        });
        let muted = self.is_muted(channel);
        let smartgain = Self::inputs_of(channel)
            .iter()
            .any(|i| self.in_smartgain(*i));
        changed |= Fader {
            label: &name,
            range: lo..=hi,
            step,
            color: if smartgain {
                AMBER
            } else if muted {
                RED
            } else {
                BLUE
            },
            centered: false,
            height: None,
        }
        .show(ui, &mut value);
        if changed {
            self.set_value(spec, sel, value);
        }

        if self.meters.is_empty() {
            ui.add_space(widgets::METER_HEIGHT);
        } else {
            self.show_meters(ui, spec, channel);
        }

        let inputs = Self::inputs_of(channel);
        ui.horizontal(|ui| {
            let count = inputs.len() as f32 + 1.0;
            let width = (ui.available_width() - 8.0 * (count - 1.0)) / count;
            for &i in &inputs {
                let on = self.status.as_ref().is_some_and(|s| s.inputs[i].phantom);
                let text = match inputs.len() {
                    1 => "48V".into(),
                    _ => format!("48V {}", i + 1),
                };
                let name = format!("Input {} 48V", i + 1);
                if widgets::toggle(ui, width, &text, &name, on, AMBER) {
                    self.toggle_phantom(i);
                }
            }
            if widgets::toggle(ui, width, "Mute", &format!("{title} mute"), muted, RED) {
                self.toggle_mute(channel);
            }
        });
    }

    fn pan_zone(&mut self, ui: &mut Ui, spec: Spec, channel: Channel) {
        let title = channel.title();
        if !channel.controls().contains(&Control::Pan) {
            ui.label(weak("Pan  L / R").size(12.5));
            ui.horizontal(|ui| {
                let width = (ui.available_width() - 8.0) / 2.0;
                for control in [Control::PanL, Control::PanR] {
                    let sel = (channel, control);
                    let name = format!("{title} {}", control.label());
                    let (lo, hi, step, unit) = scale(spec, sel);
                    let mut value = self.value(spec, sel);
                    let r = Rect::from_min_size(ui.cursor().min, vec2(width, 24.0));
                    if widgets::pressed(ui, r) {
                        self.pick(channel, control);
                    }
                    if widgets::value_box(ui, width, &mut value, lo..=hi, step, unit, &name) {
                        self.set_value(spec, sel, value);
                    }
                    if self.sel == sel {
                        let stroke = egui::Stroke::new(1.0, channel.color());
                        let kind = egui::StrokeKind::Inside;
                        ui.painter().rect_stroke(r, widgets::RADIUS, stroke, kind);
                    }
                }
            });
            return;
        }
        let sel = (channel, Control::Pan);
        if widgets::pressed(ui, ui.max_rect()) {
            self.pick(channel, Control::Pan);
        }
        let name = format!("{title} pan");
        let (lo, hi, step, unit) = scale(spec, sel);
        let mut value = self.value(spec, sel);
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Pan").size(12.5).color(self.label_color(sel)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                changed |= widgets::value_box(ui, 60.0, &mut value, lo..=hi, step, unit, &name);
            });
        });
        changed |= Fader {
            label: &name,
            range: lo..=hi,
            step,
            color: BLUE,
            centered: true,
            height: None,
        }
        .show(ui, &mut value);
        if changed {
            self.set_value(spec, sel, value);
        }
    }

    fn fader_zone(
        &mut self,
        ui: &mut Ui,
        spec: Spec,
        channel: Channel,
        color: Color32,
        zones: &Zones,
    ) {
        let sel = (channel, Control::Level);
        let name = format!("{} level", channel.title());
        let (lo, hi, step, unit) = scale(spec, sel);
        let mut value = self.value(spec, sel);
        if widgets::pressed(ui, zones.fader.union(zones.value)) {
            self.pick(channel, Control::Level);
        }
        let mut changed = at(ui, zones.fader, |ui| {
            Fader {
                label: &name,
                range: lo..=hi,
                step,
                color,
                centered: false,
                height: Some(zones.fader.height()),
            }
            .show(ui, &mut value)
        });
        changed |= at(ui, zones.value, |ui| {
            let width = ui.available_width();
            widgets::value_box(ui, width, &mut value, lo..=hi, step, unit, &name)
        });
        if self.sel == sel {
            let stroke = egui::Stroke::new(1.0, channel.color());
            let kind = egui::StrokeKind::Inside;
            ui.painter()
                .rect_stroke(zones.value, widgets::RADIUS, stroke, kind);
        }
        if changed {
            self.set_value(spec, sel, value);
        }
    }

    /// Loopback or monitor blend, and the output volumes.
    fn side(&mut self, ui: &mut Ui, spec: Spec, rect: Rect) {
        let split = Zones::new(rect).input.bottom() + 5.0;
        let upper = Rect::from_min_max(rect.min, pos2(rect.right(), split - 4.0));
        let lower = Rect::from_min_max(pos2(rect.left(), split + 4.0), rect.max);

        let monitor = self.sel.0 == Channel::Monitor;
        if widgets::card(ui, upper, monitor.then_some(GREEN)) && spec.has_monitor {
            self.pick(Channel::Monitor, Control::Level);
        }
        at(ui, upper.shrink2(vec2(12.0, 8.0)), |ui| {
            if spec.has_monitor {
                self.monitor(ui, spec);
            } else {
                self.loopback(ui, spec);
            }
        });

        let outputs = spec.num_output_pairs;
        let selected = matches!(self.sel.0, Channel::Output(_));
        widgets::card(ui, lower, selected.then_some(GREEN));
        let width = rect.width() / outputs as f32;
        for i in 0..outputs {
            let channel = Channel::Output(i);
            let left = rect.left() + width * i as f32;
            let r = Rect::from_x_y_ranges(left..=left + width, rect.y_range());
            let zones = Zones::new(r);
            at(ui, zones.pan.translate(vec2(0.0, 5.0)), |ui| {
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new(channel.title()).strong().size(14.0));
                    ui.label(weak(format!("Phones {}", i + 1)).size(12.0));
                });
            });
            let muted = self.is_muted(channel);
            let color = if muted { RED } else { GREEN };
            self.fader_zone(ui, spec, channel, color, &zones);
            let name = format!("{} mute", channel.title());
            let clicked = at(ui, zones.buttons, |ui| {
                let width = ui.available_width();
                widgets::toggle(ui, width, "Mute", &name, muted, RED)
            });
            if clicked {
                self.toggle_mute(channel);
            }
        }
    }

    fn monitor(&mut self, ui: &mut Ui, spec: Spec) {
        let sel = (Channel::Monitor, Control::Level);
        let name = "Monitor mix level";
        let (lo, hi, step, unit) = scale(spec, sel);
        let mut value = self.value(spec, sel);
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Monitor mix").strong().size(14.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                changed |= widgets::value_box(ui, 60.0, &mut value, lo..=hi, step, unit, name);
            });
        });
        changed |= Fader {
            label: name,
            range: lo..=hi,
            step,
            color: GREEN,
            centered: true,
            height: None,
        }
        .show(ui, &mut value);
        ui.horizontal(|ui| {
            ui.label(weak("Inputs").size(12.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(weak("Computer").size(12.0));
            });
        });
        if changed {
            self.set_value(spec, sel, value);
        }
    }

    /// Source of the loopback recording channels.
    fn loopback(&mut self, ui: &mut Ui, spec: Spec) {
        ui.spacing_mut().item_spacing = vec2(8.0, 3.0);
        let title = ui.label(RichText::new("Loopback records").strong().size(14.0));
        title.on_hover_text("What apps get when they record the loopback channels, 5|6.");
        let current = self.status.as_ref().and_then(|s| s.loopback);
        let sources = spec.mixer_sources();
        let mut choice = None;
        let width = (ui.available_width() - 8.0) / 2.0;
        ui.horizontal_top(|ui| {
            for group in [0..sources, sources..sources + spec.num_output_pairs] {
                ui.vertical(|ui| {
                    for i in group {
                        let text = match i.checked_sub(sources) {
                            None => Channel::Computer(i).title(),
                            Some(m) => format!("Mix {}", spec.mix_label(m)),
                        };
                        let name = format!("Loopback {text}");
                        if widgets::toggle(ui, width, &text, &name, current == Some(i), GREEN) {
                            choice = Some(i);
                        }
                    }
                });
            }
        });
        if let Some(i) = choice.filter(|i| current != Some(*i)) {
            if let Some(status) = &mut self.status {
                status.loopback = Some(i);
            }
            self.send(Cmd::Loopback(i));
        }
    }

    fn guess_notice(&mut self, ui: &mut Ui) {
        let frame = Frame::new()
            .fill(AMBER.gamma_multiply(0.12))
            .corner_radius(widgets::RADIUS)
            .inner_margin(Margin::symmetric(12, 6));
        frame.show(ui, |ui| {
            ui.horizontal(|ui| {
                let text = "The device cannot report its mix. These levels are not the real ones.";
                ui.label(RichText::new(text).color(AMBER));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let all = ui.button("Send these levels");
                    let all = all.on_hover_text("Replaces every mix level on the device");
                    if all.clicked() {
                        self.mixer_guess = false;
                        self.send(Cmd::WholeMixer(self.mixer.clone()));
                    }
                });
            });
        });
    }

    // -- presets --

    fn open_save(&mut self) {
        self.dialog = Some(Dialog::Save {
            name: "config".into(),
            fresh: true,
        });
    }

    fn open_load(&mut self) {
        self.dialog = Some(Dialog::Load { cursor: 0 });
    }

    fn dialog(&mut self, ctx: &Context) {
        let (Some(spec), Some(mut dialog)) = (self.spec(), self.dialog.take()) else {
            return;
        };
        let presets = self.store.presets(spec);
        let (up, down, enter) = ctx.input(|i| {
            let tab = i.key_pressed(Key::Tab);
            (
                i.key_pressed(Key::ArrowUp) || (tab && i.modifiers.shift),
                i.key_pressed(Key::ArrowDown) || (tab && !i.modifiers.shift),
                i.key_pressed(Key::Enter),
            )
        });
        let step = |cursor: Option<usize>| {
            let n = presets.len();
            match cursor {
                _ if n == 0 || up == down => cursor,
                None => Some(if down { 0 } else { n - 1 }),
                Some(c) => Some((c + if down { 1 } else { n - 1 }) % n),
            }
        };
        let mut done = false;
        let mut cmd = None;

        let frame = Frame::window(&ctx.global_style()).inner_margin(Margin::same(20));
        let modal = Modal::new(egui::Id::unique("presets"))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(380.0);
                match &mut dialog {
                    Dialog::Save { name, fresh } => {
                        ui.label(RichText::new("Save preset").size(18.0).strong());
                        let edit = TextEdit::singleline(name)
                            .desired_width(f32::INFINITY)
                            .margin(Margin::symmetric(10, 7));
                        let edit = ui.add(edit);
                        if std::mem::take(fresh) {
                            edit.request_focus();
                        }
                        let cursor = presets.iter().position(|p| p == name.trim());
                        let next = step(cursor).filter(|_| up != down);
                        if let Some(i) = next.or(preset_list(ui, &presets, cursor)) {
                            name.clone_from(&presets[i]);
                        }
                        ui.label(
                            weak("\"config\" is the one auto-load uses when the device connects.")
                                .size(12.0),
                        );
                        let path = self.store.preset(spec, name);
                        if let Err(e) = &path
                            && !name.trim().is_empty()
                        {
                            ui.label(RichText::new(e.to_string()).color(RED).size(12.0));
                        }
                        let label = if cursor.is_some() {
                            "Overwrite"
                        } else {
                            "Save"
                        };
                        let go = dialog_buttons(ui, label, path.is_ok(), &mut done);
                        if let Ok(path) = path
                            && (go || enter)
                        {
                            cmd = Some(Cmd::Save(path));
                        }
                    }
                    Dialog::Load { cursor } => {
                        ui.label(RichText::new("Load preset").size(18.0).strong());
                        if presets.is_empty() {
                            ui.label(weak("No presets saved yet."));
                        } else {
                            *cursor = step(Some(*cursor)).unwrap_or(0).min(presets.len() - 1);
                            if let Some(i) = preset_list(ui, &presets, Some(*cursor)) {
                                *cursor = i;
                            }
                        }
                        if !self.demo {
                            ui.add_space(4.0);
                            let mut on = autostart_enabled();
                            let cb = ui
                                .add(egui::Checkbox::new(&mut on, "Load default preset on login"))
                                .on_hover_text(
                                    "Runs `evoctl load` automatically when your session starts.",
                                );
                            if cb.changed()
                                && let Err(e) = set_autostart(on)
                            {
                                let now = ctx.input(|i| i.time);
                                self.notify(format!("Autostart error: {e}"), true, now);
                            }
                        }
                        let go = dialog_buttons(ui, "Load", !presets.is_empty(), &mut done);
                        if let Some(name) = presets.get(*cursor)
                            && (go || enter)
                            && let Ok(path) = self.store.preset(spec, name)
                        {
                            cmd = Some(Cmd::Load(path));
                        }
                    }
                }
            });
        done |= modal.should_close();
        if let Some(cmd) = cmd {
            self.send(cmd);
        } else if !done {
            self.dialog = Some(dialog);
        }
    }
}

/// Rows shared by all columns, so faders line up.
struct Zones {
    title: Rect,
    input: Rect,
    pan: Rect,
    fader: Rect,
    value: Rect,
    buttons: Rect,
}

impl Zones {
    fn new(card: Rect) -> Self {
        let inner = card.shrink2(vec2(10.0, 8.0));
        let row = |top: f32, height: f32| {
            Rect::from_min_size(pos2(inner.left(), top), vec2(inner.width(), height))
        };
        let title = row(inner.top(), 20.0);
        let input = row(title.bottom() + 4.0, 96.0);
        let pan = row(input.bottom() + 12.0, 50.0);
        let buttons = row(inner.bottom() - 24.0, 24.0);
        let value = row(buttons.top() - 30.0, 24.0);
        let fader = Rect::from_min_max(
            pos2(inner.left(), pan.bottom() + 4.0),
            pos2(inner.right(), value.top() - 4.0),
        );
        Self {
            title,
            input,
            pan,
            fader,
            value,
            buttons,
        }
    }
}

/// Contents at a fixed place.
fn at<R>(ui: &mut Ui, rect: Rect, contents: impl FnOnce(&mut Ui) -> R) -> R {
    let place = UiBuilder::new().max_rect(rect);
    let contents = |ui: &mut Ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        contents(ui)
    };
    ui.scope_builder(place, contents).inner
}

fn section(ui: &mut Ui, rect: Rect, text: &str) {
    at(ui, rect.translate(vec2(2.0, 4.0)), |ui| {
        ui.add(egui::Label::new(weak(text).size(12.5)).extend());
    });
}

fn preset_list(ui: &mut Ui, presets: &[String], cursor: Option<usize>) -> Option<usize> {
    let mut clicked = None;
    ScrollArea::vertical().max_height(190.0).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.with_layout(Layout::top_down_justified(Align::Min), |ui| {
            for (i, name) in presets.iter().enumerate() {
                let row = ui.selectable_label(cursor == Some(i), name);
                if row.clicked() {
                    clicked = Some(i);
                }
                if cursor == Some(i) && ui.input(|i| !i.keys_down.is_empty()) {
                    row.scroll_to_me(None);
                }
            }
        });
    });
    clicked
}

/// Returns true when the action button is clicked.
fn dialog_buttons(ui: &mut Ui, action: &str, enabled: bool, cancel: &mut bool) -> bool {
    ui.add_space(6.0);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let text = RichText::new(action).color(BG).strong();
        let button = Button::new(text).fill(if enabled { BLUE } else { LINE });
        let go = ui.add_enabled(enabled, button).clicked();
        *cancel |= ui.button("Cancel").clicked();
        go
    })
    .inner
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.show(ui);
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.worker = None; // waits for pending writes
    }

    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        Color32::to_normalized_gamma_f32(BG)
    }
}

pub fn options() -> eframe::NativeOptions {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../../assets/evoctl.png"));
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("EVO Control")
        .with_app_id("evoctl")
        .with_inner_size(WINDOW)
        .with_min_inner_size([720.0, 420.0]);
    if let Ok(icon) = icon {
        viewport = viewport.with_icon(icon);
    }
    eframe::NativeOptions {
        viewport,
        ..Default::default()
    }
}

pub fn run(backend: Backend, wanted: Option<Spec>, demo: bool) -> eframe::Result {
    let create = move |cc: &eframe::CreationContext<'_>| {
        let app = App::new(&cc.egui_ctx, backend, wanted, demo);
        Ok(Box::new(app) as Box<dyn eframe::App>)
    };
    eframe::run_native("evoctl", options(), Box::new(create))
}

#[cfg(test)]
mod tests;
