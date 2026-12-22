//! Background thread that owns the device, so the UI never waits on USB.

use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::backend::{Backend, Problem, describe};
use crate::config::Mixer;
use crate::controller::{Controller, PEAK_MIN, Status};
use crate::device::{DeviceSpec, Target};
use crate::rate::Rate;

const POLL: Duration = Duration::from_millis(150);
/// Peaks are held by the device between readings, so none is missed.
const METER_POLL: Duration = Duration::from_millis(33);
const RETRY: Duration = Duration::from_millis(1000);
const RATE_POLL: Duration = Duration::from_millis(1000);
const SAVE_DELAY: Duration = Duration::from_millis(300);

type Spec = &'static DeviceSpec;

#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    Monitor(i64),
    Volume(usize, f64),
    Gain(usize, f64),
    Mute(Target, bool),
    Phantom(usize, bool),
    /// Linking also needs `Mixer::link`, sent as `Mixer`.
    Link(usize, bool),
    Loopback(usize),
    /// Sends what changed since the last one.
    Mixer(Mixer),
    /// Sends every mixer value, making the device match the shadow state.
    WholeMixer(Mixer),
    Save(PathBuf),
    Load(PathBuf),
    Select(Spec),
    /// Inputs to set.
    Smartgain(Vec<usize>),
    /// Cancels Smartgain or clears a failure.
    StopSmartgain,
    /// `None`: PipeWire picks it.
    Rate(Option<u32>),
    /// `None`: PipeWire picks it.
    Quantum(Option<u32>),
}

impl Cmd {
    /// Whether `later` makes this command pointless.
    fn replaced_by(&self, later: &Cmd) -> bool {
        match (self, later) {
            (Cmd::Monitor(_), Cmd::Monitor(_))
            | (Cmd::Rate(_), Cmd::Rate(_))
            | (Cmd::Quantum(_), Cmd::Quantum(_))
            | (Cmd::Loopback(_), Cmd::Loopback(_))
            | (Cmd::Mixer(_), Cmd::Mixer(_)) => true,
            (Cmd::Volume(a, _), Cmd::Volume(b, _)) | (Cmd::Gain(a, _), Cmd::Gain(b, _)) => a == b,
            (Cmd::Mute(a, _), Cmd::Mute(b, _)) => a == b,
            (Cmd::Phantom(a, _), Cmd::Phantom(b, _)) => a == b,
            _ => false,
        }
    }

    /// Commands that depend on everything sent before them.
    fn is_barrier(&self) -> bool {
        matches!(
            self,
            Cmd::Save(_)
                | Cmd::Load(_)
                | Cmd::Select(_)
                | Cmd::Link(..)
                | Cmd::WholeMixer(_)
                | Cmd::Smartgain(_)
                | Cmd::StopSmartgain
        )
    }
}

/// Keeps only the last value sent to each control.
fn coalesce(cmds: Vec<Cmd>) -> Vec<Cmd> {
    let mut kept: Vec<Cmd> = Vec::new();
    for cmd in cmds {
        let start = kept.iter().rposition(Cmd::is_barrier).map_or(0, |i| i + 1);
        if let Some(i) = kept[start..].iter().position(|c| c.replaced_by(&cmd)) {
            kept.remove(start + i);
        }
        kept.push(cmd);
    }
    kept
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Devices(Vec<Spec>),
    Connected(Spec),
    Disconnected(Problem),
    /// `seq` is the last command applied before reading.
    Status {
        seq: u64,
        status: Status,
    },
    /// `None`: never saved, so the real levels are unknown.
    Mixer(Option<Mixer>),
    /// The device does not report peaks.
    NoMeters,
    /// `None`: PipeWire is not available.
    Rate(Option<Rate>),
    Message {
        text: String,
        error: bool,
    },
}

/// Highest peaks not shown yet, empty if none.
type Peaks = Arc<Mutex<Vec<f64>>>;

pub struct Worker {
    tx: Option<Sender<Cmd>>,
    events: Receiver<Event>,
    peaks: Peaks,
    /// Number of commands sent.
    pub seq: u64,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn spawn(
        backend: Backend,
        wanted: Option<Spec>,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let (tx, cmds) = channel();
        let (event_tx, events) = channel();
        let notify = Arc::new(notify);
        let redraw = notify.clone();
        let emit = move |event| {
            let _ = event_tx.send(event);
            notify();
        };
        let peaks = Peaks::default();
        let state = State {
            backend,
            wanted,
            emit: Box::new(emit),
            redraw: Box::new(move || redraw()),
            peaks: peaks.clone(),
            devices: Vec::new(),
            link: None,
            problem: None,
            seq: 0,
            rate: None,
        };
        Self {
            tx: Some(tx),
            events,
            peaks,
            seq: 0,
            thread: Some(std::thread::spawn(move || state.run(&cmds))),
        }
    }

    pub fn send(&mut self, cmd: Cmd) {
        self.seq += 1;
        if let Some(tx) = &self.tx {
            let _ = tx.send(cmd);
        }
    }

    pub fn poll(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }

    /// Peaks of each mixer input since the last call, empty if there are none.
    pub fn take_peaks(&self) -> Vec<f64> {
        std::mem::take(&mut *self.peaks.lock().unwrap())
    }

    #[cfg(test)]
    fn wait(&self) -> Event {
        self.events.recv_timeout(Duration::from_secs(5)).unwrap()
    }
}

impl Drop for Worker {
    /// Applies pending commands and saves the mixer before returning.
    fn drop(&mut self) {
        self.tx = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Link {
    evo: Controller,
    mixer: Option<Mixer>,
    /// First unsaved mixer change.
    dirty: Option<Instant>,
    stamp: Stamp,
    sent: Option<(u64, Status)>,
    failing: bool,
    meters: bool,
}

/// Identifies a version of the mixer file.
type Stamp = Option<(u64, i64, i64)>;

struct State {
    backend: Backend,
    wanted: Option<Spec>,
    emit: Box<dyn Fn(Event) + Send>,
    redraw: Box<dyn Fn() + Send>,
    peaks: Peaks,
    devices: Vec<Spec>,
    link: Option<Link>,
    problem: Option<Problem>,
    seq: u64,
    /// Last rate sent and when it was read.
    rate: Option<(Instant, Option<Rate>)>,
}

fn is_gone(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(libc::ENODEV | libc::ESHUTDOWN))
}

impl State {
    fn run(mut self, cmds: &Receiver<Cmd>) {
        self.tick(); // connect before looking at commands
        let mut next = Instant::now() + POLL;
        let mut next_meters = Instant::now();
        loop {
            let metered = self.link.as_ref().is_some_and(|l| l.meters);
            let wake = if metered { next.min(next_meters) } else { next };
            match cmds.recv_timeout(wake.saturating_duration_since(Instant::now())) {
                Ok(first) => {
                    let batch: Vec<_> = std::iter::once(first).chain(cmds.try_iter()).collect();
                    let count = batch.len() as u64;
                    for cmd in coalesce(batch) {
                        self.execute(cmd);
                    }
                    self.seq += count;
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    self.flush();
                    return;
                }
            }
            if Instant::now() >= next_meters {
                self.read_peaks();
                next_meters = Instant::now() + METER_POLL;
            }
            if Instant::now() >= next {
                self.tick();
                let healthy = self.link.as_ref().is_some_and(|l| !l.failing);
                next = Instant::now() + if healthy { POLL } else { RETRY };
            }
        }
    }

    fn message(&self, text: impl Into<String>, error: bool) {
        let text = text.into();
        (self.emit)(Event::Message { text, error });
    }

    fn tick(&mut self) {
        let devices = (self.backend.detect)();
        if devices != self.devices {
            self.devices.clone_from(&devices);
            (self.emit)(Event::Devices(devices));
        }
        if self.link.is_none() {
            self.connect();
        }
        self.sync_mixer_file();
        self.read_status();
        if self.rate.is_none_or(|(at, _)| at.elapsed() >= RATE_POLL) {
            self.read_rate();
        }
    }

    fn read_rate(&mut self) {
        let Some(link) = &self.link else { return };
        let rate = self.backend.clock.get(link.evo.spec).ok();
        if self.rate.is_none_or(|(_, old)| old != rate) {
            (self.emit)(Event::Rate(rate));
        }
        self.rate = Some((Instant::now(), rate));
    }

    fn connect(&mut self) {
        let opened = self
            .backend
            .resolve(self.wanted)
            .and_then(|spec| Ok((spec, self.backend.connect(spec)?)));
        match opened {
            Ok((spec, io)) => {
                // Stay on this device if another one is plugged in later.
                self.wanted = Some(spec);
                self.problem = None;
                self.peaks.lock().unwrap().clear();
                self.link = Some(Link {
                    evo: Controller::new(spec, io),
                    mixer: None,
                    dirty: None,
                    stamp: None,
                    sent: None,
                    failing: false,
                    meters: spec.has_meters,
                });
                (self.emit)(Event::Connected(spec));
                self.reload_mixer();
            }
            Err(problem) => {
                if self.problem.as_ref() != Some(&problem) {
                    self.problem = Some(problem.clone());
                    (self.emit)(Event::Disconnected(problem));
                }
            }
        }
    }

    fn disconnect(&mut self) {
        self.flush();
        if self.link.take().is_some() {
            let problem = Problem::NotPlugged(self.wanted);
            self.problem = Some(problem.clone());
            (self.emit)(Event::Disconnected(problem));
        }
    }

    fn stamp(&self, spec: Spec) -> Stamp {
        let meta = fs::metadata(self.backend.store.mixer_file(spec)).ok()?;
        Some((meta.ino(), meta.mtime(), meta.mtime_nsec()))
    }

    fn reload_mixer(&mut self) {
        let Some(spec) = self.link.as_ref().map(|l| l.evo.spec) else {
            return;
        };
        let stamp = self.stamp(spec);
        let mixer = self.backend.store.load_mixer(spec).unwrap_or_else(|e| {
            self.message(format!("Mixer state error: {e}"), true);
            None
        });
        if let Some(link) = &mut self.link {
            link.stamp = stamp;
            link.dirty = None;
            link.mixer.clone_from(&mixer);
        }
        (self.emit)(Event::Mixer(mixer));
    }

    /// Saves our changes, or picks up those made by another `evoctl`.
    fn sync_mixer_file(&mut self) {
        let Some(link) = &self.link else { return };
        match link.dirty {
            Some(since) if since.elapsed() >= SAVE_DELAY => self.flush(),
            None if self.stamp(link.evo.spec) != link.stamp => self.reload_mixer(),
            _ => {}
        }
    }

    fn flush(&mut self) {
        let Some(link) = &mut self.link else { return };
        let (Some(_), Some(mixer)) = (link.dirty.take(), &link.mixer) else {
            return;
        };
        let spec = link.evo.spec;
        let saved = self.backend.store.save_mixer(spec, mixer);
        let stamp = self.stamp(spec);
        if let Some(link) = &mut self.link {
            link.stamp = stamp;
        }
        if let Err(e) = saved {
            self.message(format!("Cannot save mixer state: {e}"), true);
        }
    }

    fn read_peaks(&mut self) {
        let Some(link) = self.link.as_mut().filter(|l| l.meters) else {
            return;
        };
        match link.evo.peaks() {
            Ok(new) => {
                let heard = new.iter().any(|db| *db > PEAK_MIN);
                let mut peaks = self.peaks.lock().unwrap();
                peaks.resize(new.len(), PEAK_MIN);
                for (peak, new) in peaks.iter_mut().zip(new) {
                    *peak = peak.max(new);
                }
                drop(peaks);
                if heard {
                    (self.redraw)();
                }
            }
            Err(e) if is_gone(&e) => self.disconnect(),
            // Everything else keeps working without meters.
            Err(_) => {
                link.meters = false;
                self.peaks.lock().unwrap().clear();
                (self.emit)(Event::NoMeters);
            }
        }
    }

    fn read_status(&mut self) {
        let Some(link) = &mut self.link else { return };
        match link.evo.status() {
            Ok(status) => {
                link.failing = false;
                let current = (self.seq, status);
                if link.sent.as_ref() != Some(&current) {
                    link.sent = Some(current.clone());
                    let (seq, status) = current;
                    (self.emit)(Event::Status { seq, status });
                }
            }
            Err(e) if is_gone(&e) => self.disconnect(),
            Err(e) => {
                if !std::mem::replace(&mut link.failing, true) {
                    self.message(describe(&e), true);
                }
            }
        }
    }

    fn execute(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Select(spec) => {
                self.flush();
                self.link = None;
                self.wanted = Some(spec);
                self.connect();
                return;
            }
            Cmd::Save(_) | Cmd::Load(_) => self.flush(),
            Cmd::Rate(rate) => {
                if let Err(e) = self.backend.clock.set(rate) {
                    self.message(format!("Cannot change the sample rate: {e}"), true);
                }
                return self.read_rate();
            }
            Cmd::Quantum(quantum) => {
                if let Err(e) = self.backend.clock.set_quantum(quantum) {
                    self.message(format!("Cannot change the quantum: {e}"), true);
                }
                return self.read_rate();
            }
            _ => {}
        }
        let Some(link) = &mut self.link else { return };
        let evo = &mut link.evo;
        let result = match &cmd {
            Cmd::Monitor(v) if evo.spec.has_monitor => evo.set_monitor(*v),
            Cmd::Volume(i, db) => evo.set_volume(*i, *db),
            Cmd::Gain(i, db) => evo.set_gain(*i, *db),
            Cmd::Mute(t, on) => evo.set_mute(*t, *on),
            Cmd::Phantom(i, on) => evo.set_phantom(*i, *on),
            Cmd::Link(pair, on) => evo.set_link(*pair, *on),
            Cmd::Loopback(source) if evo.spec.has_loopback => evo.set_loopback(*source),
            Cmd::Mixer(mixer) | Cmd::WholeMixer(mixer) => {
                let channels = match (&cmd, &link.mixer) {
                    (Cmd::WholeMixer(_), _) => mixer.channels(),
                    (_, Some(old)) => mixer.changes(old),
                    (_, None) => mixer.changes(&Mixer::new(evo.spec)),
                };
                mixer.send(evo, &channels).map(|()| {
                    link.mixer = Some(mixer.clone());
                    link.dirty.get_or_insert_with(Instant::now);
                })
            }
            Cmd::Save(path) => self.backend.store.save(evo, &self.backend.clock, path),
            Cmd::Load(path) => self.backend.store.load(evo, &self.backend.clock, path),
            Cmd::Smartgain(inputs) if evo.spec.has_smartgain => evo.start_smartgain(inputs),
            Cmd::StopSmartgain if evo.spec.has_smartgain => evo.stop_smartgain(),
            Cmd::Monitor(_)
            | Cmd::Loopback(_)
            | Cmd::Select(_)
            | Cmd::Rate(_)
            | Cmd::Quantum(_)
            | Cmd::Smartgain(_)
            | Cmd::StopSmartgain => Ok(()),
        };
        self.report(&cmd, result);
    }

    fn report(&mut self, cmd: &Cmd, result: io::Result<()>) {
        let name = |path: &PathBuf| path.file_stem().unwrap_or_default().display().to_string();
        match result {
            Err(e) if is_gone(&e) => return self.disconnect(),
            Err(e) => {
                let what = match cmd {
                    Cmd::Save(_) => "Save error",
                    Cmd::Load(_) => "Load error",
                    _ => "Error",
                };
                self.message(format!("{what}: {}", describe(&e)), true);
                // Make the UI drop values that never reached the device.
                if let Some(link) = &mut self.link {
                    link.sent = None;
                    if matches!(cmd, Cmd::Mixer(_) | Cmd::WholeMixer(_)) {
                        let mixer = link.mixer.clone();
                        (self.emit)(Event::Mixer(mixer));
                    }
                }
            }
            Ok(()) => match cmd {
                Cmd::Save(path) => self.message(format!("Saved preset \"{}\"", name(path)), false),
                Cmd::Load(path) => self.message(format!("Loaded preset \"{}\"", name(path)), false),
                Cmd::WholeMixer(_) => self.message("Mixer values sent", false),
                _ => {}
            },
        }
        if matches!(cmd, Cmd::Load(_)) {
            self.reload_mixer();
            self.read_rate();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Store;
    use crate::device::EVO8;
    use crate::transport::{FU_INPUT, MU_MIXER, MemTransport};

    fn setup() -> (Worker, MemTransport, Store, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store(dir.path().into());
        let mem = MemTransport::demo(&EVO8);
        let backend = Backend::memory(&EVO8, mem.clone(), store.clone());
        (Worker::spawn(backend, None, || ()), mem, store, dir)
    }

    fn until<T>(worker: &Worker, mut pick: impl FnMut(Event) -> Option<T>) -> T {
        loop {
            if let Some(x) = pick(worker.wait()) {
                return x;
            }
        }
    }

    fn status_at(worker: &Worker, seq: u64) -> Status {
        until(worker, |e| match e {
            Event::Status { seq: s, status } if s == seq => Some(status),
            _ => None,
        })
    }

    /// Input 3 in the second mix.
    fn mixer(volume: f64) -> Mixer {
        let mut mixer = Mixer::new(&EVO8);
        mixer.mixes[1][2].volume = volume;
        mixer
    }

    #[test]
    fn coalesce_keeps_last_value_and_barriers() {
        let cmds = vec![
            Cmd::Gain(0, 1.0),
            Cmd::Gain(1, 5.0),
            Cmd::Gain(0, 2.0),
            Cmd::Save("a".into()),
            Cmd::Gain(0, 3.0),
            Cmd::Gain(0, 4.0),
        ];
        let expected = vec![
            Cmd::Gain(1, 5.0),
            Cmd::Gain(0, 2.0),
            Cmd::Save("a".into()),
            Cmd::Gain(0, 4.0),
        ];
        assert_eq!(coalesce(cmds), expected);
    }

    #[test]
    fn applies_commands_and_reports_device_changes() {
        let (mut worker, mem, _, _dir) = setup();
        assert_eq!(worker.wait(), Event::Devices(vec![&EVO8]));
        assert_eq!(worker.wait(), Event::Connected(&EVO8));
        assert_eq!(worker.wait(), Event::Mixer(None));

        worker.send(Cmd::Gain(2, 33.0));
        assert_eq!(status_at(&worker, 1).inputs[2].gain, 33.0);

        // Knob turned on the device itself.
        let gain = (12i16 * 256).to_le_bytes().to_vec();
        mem.0.lock().unwrap().regs.insert((0x0203, FU_INPUT), gain);
        assert_eq!(status_at(&worker, 1).inputs[2].gain, 12.0);
    }

    #[test]
    fn smartgain_reports_each_phase() {
        use crate::controller::Phase;
        let (mut worker, _, _, _dir) = setup();
        status_at(&worker, 0);
        worker.send(Cmd::Smartgain(vec![0]));
        let phase = |p| {
            until(&worker, |e| match e {
                Event::Status { status, .. } if status.smartgain.as_ref()?.phase == p => {
                    Some(status)
                }
                _ => None,
            })
        };
        assert!(phase(Phase::Listening).smartgain.unwrap().inputs[0]);
        assert_eq!(phase(Phase::Done).inputs[0].gain, 24.0);
        phase(Phase::Idle);
    }

    #[test]
    fn changes_the_sample_rate() {
        let (mut worker, _, _, _dir) = setup();
        let rate = |worker: &Worker| {
            until(worker, |e| match e {
                Event::Rate(r) => Some(r.unwrap()),
                _ => None,
            })
        };
        assert_eq!(rate(&worker).forced, None);
        worker.send(Cmd::Rate(Some(96000)));
        assert_eq!(rate(&worker).running, Some(96000));
    }

    #[test]
    fn saves_mixer_on_exit_and_loads_presets() {
        let (mut worker, mem, store, _dir) = setup();
        let preset = store.preset(&EVO8, "live").unwrap();
        worker.send(Cmd::Mixer(mixer(-7.0)));
        worker.send(Cmd::Save(preset.clone()));
        worker.send(Cmd::Mixer(mixer(-50.0)));
        drop(worker);
        let saved = store.load_mixer(&EVO8).unwrap().unwrap();
        assert_eq!(saved.mixes[1][2].volume, -50.0);
        assert_eq!(store.presets(&EVO8), ["live"]);

        let backend = Backend::memory(&EVO8, mem.clone(), store);
        let mut worker = Worker::spawn(backend, None, || ());
        worker.send(Cmd::Load(preset));
        let mixer = until(&worker, |e| match e {
            Event::Mixer(Some(m)) if m.mixes[1][2].volume == -7.0 => Some(m),
            _ => None,
        });
        assert_eq!(mixer.mixes[0], Mixer::new(&EVO8).mixes[0]);
        let cn = 0x0100 | (2 * 4 + 2);
        let raw = mem.0.lock().unwrap().regs[&(cn, MU_MIXER)].clone();
        assert_eq!(raw, crate::controller::db_to_usb(-10.0103).to_le_bytes());
    }

    #[test]
    fn picks_up_external_mixer_changes() {
        let (worker, _, store, _dir) = setup();
        until(&worker, |e| (e == Event::Mixer(None)).then_some(()));
        let mixer = mixer(-3.0);
        store.save_mixer(&EVO8, &mixer).unwrap();
        until(&worker, |e| {
            (e == Event::Mixer(Some(mixer.clone()))).then_some(())
        });
    }

    #[test]
    fn keeps_the_highest_pending_peak() {
        let (worker, mem, _, _dir) = setup();
        let set = |raw| mem.0.lock().unwrap().peaks[2] = raw;
        status_at(&worker, 0);
        set(65535);
        std::thread::sleep(METER_POLL * 4);
        set(0);
        std::thread::sleep(METER_POLL * 4);
        assert!(worker.take_peaks()[2] > -0.01);
        std::thread::sleep(METER_POLL * 4);
        assert_eq!(worker.take_peaks()[2], PEAK_MIN);
    }

    #[test]
    fn works_without_meters() {
        let (mut worker, mem, _, _dir) = setup();
        mem.0.lock().unwrap().peaks.clear();
        until(&worker, |e| (e == Event::NoMeters).then_some(()));
        assert!(worker.take_peaks().is_empty());
        worker.send(Cmd::Gain(0, 7.0));
        assert_eq!(status_at(&worker, 1).inputs[0].gain, 7.0);
    }

    #[test]
    fn reconnects() {
        let (worker, mem, _, _dir) = setup();
        status_at(&worker, 0);
        mem.0.lock().unwrap().fail = Some(libc::ENODEV);
        let gone = Event::Disconnected(Problem::NotPlugged(Some(&EVO8)));
        until(&worker, |e| (e == gone).then_some(()));
        mem.0.lock().unwrap().fail = None;
        until(&worker, |e| (e == Event::Connected(&EVO8)).then_some(()));
        status_at(&worker, 0);
    }

    #[test]
    fn failed_mixer_write_restores_ui_state() {
        let (mut worker, mem, store, _dir) = setup();
        status_at(&worker, 0);
        mem.0.lock().unwrap().fail = Some(libc::EPIPE);
        worker.send(Cmd::Mixer(mixer(0.0)));
        until(&worker, |e| {
            matches!(e, Event::Message { error: true, .. }).then_some(())
        });
        until(&worker, |e| (e == Event::Mixer(None)).then_some(()));
        drop(worker);
        assert_eq!(store.load_mixer(&EVO8).unwrap(), None);
    }
}
