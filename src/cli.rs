//! `evoctl` command line. Choices and help depend on the device.

use std::io::{self, Write};
use std::path::PathBuf;

use clap::builder::PossibleValuesParser;
use clap::error::ErrorKind;
use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use serde_json::Value;

use crate::backend::{Backend, describe};
use crate::config::{Channel, Mixer, Strip, autostart_enabled, set_autostart, status_json};
use crate::controller::{Controller, Phase, Status, db_to_usb};
use crate::device::{DEVICES, DeviceSpec, EVO8, MIX_MAX, MIX_MIN, Target};
use crate::device::{VOL_MAX, VOL_MIN};
use crate::device::{computer_key, pair_label, source_key};
use crate::diag;
use crate::rate::{self, QUANTUMS, RATES};

/// Global options, needed before the device-specific parser can be built.
#[derive(Debug, Default, PartialEq)]
pub struct Globals {
    pub device: Option<&'static DeviceSpec>,
    pub demo: bool,
    help: bool,
}

impl Globals {
    pub fn scan(args: &[String]) -> Self {
        let mut globals = Self::default();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let device = match arg.as_str() {
                "--demo" => {
                    globals.demo = true;
                    None
                }
                "-h" | "--help" => {
                    globals.help = true;
                    None
                }
                "-d" | "--device" => args.next().map(String::as_str),
                a => a.strip_prefix("--device=").or(a.strip_prefix("-d")),
            };
            globals.device = device.and_then(DeviceSpec::by_name).or(globals.device);
        }
        globals
    }
}

fn number(id: &'static str) -> Arg {
    Arg::new(id)
        .long(id)
        .value_parser(value_parser!(f64))
        .allow_negative_numbers(true)
}

fn target_arg(spec: &DeviceSpec) -> Arg {
    let targets: Vec<_> = spec.targets().map(|t| spec.target_key(t)).collect();
    Arg::new("target")
        .long("target")
        .short('t')
        .value_parser(PossibleValuesParser::new(targets))
}

fn on_off_arg(id: &'static str) -> Arg {
    let value = PossibleValuesParser::new(["0", "1"]);
    Arg::new(id).long(id).value_parser(value)
}

fn mixer_command(spec: &DeviceSpec) -> Command {
    let mixes: Vec<_> = (0..spec.num_output_pairs)
        .map(|m| format!("{m}=MIX {}", spec.mix_label(m)))
        .collect();
    let channel = |name: String, about: String| {
        Command::new(name)
            .about(about)
            .arg_required_else_help(true)
            .arg(number("volume").help("dB, -128 (silence) to 6. 0 = pass as is."))
            .arg(on_off_arg("mute").help("Silence it in this mix, keeping its volume."))
            .arg(on_off_arg("solo").help("Silence the channels of this mix without solo."))
            .arg(
                Arg::new("mix-output")
                    .long("mix-output")
                    .value_parser(value_parser!(u8).range(0..spec.num_output_pairs as i64))
                    .default_value("0")
                    .help(format!("Mix to change ({}).", mixes.join(", "))),
            )
    };
    let inputs = (0..spec.num_inputs).map(|i| {
        let key = spec.input_key(i);
        let about = format!("Set {key} in a mix.");
        channel(key, about).arg(number("pan").help("-100 (left) to 100 (right)."))
    });
    let computer = (0..spec.mixer_sources()).map(|i| {
        let about = format!("Set computer playback {} in a mix.", pair_label(i));
        channel(computer_key(i), about)
            .visible_alias(source_key(i))
            .arg(number("pan-l").help("L channel, -100 (left) to 100 (right)."))
            .arg(number("pan-r").help("R channel, -100 (left) to 100 (right)."))
    });
    let follow = Command::new("follow")
        .about("1 = every output plays the first mix, 0 = each has its own.")
        .arg(
            Arg::new("value")
                .required(true)
                .value_parser(PossibleValuesParser::new(["0", "1"])),
        );
    Command::new("mixer")
        .visible_alias("m")
        .about("Set what each output plays.")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommands(inputs.chain(computer))
        .subcommands((spec.num_output_pairs > 1).then_some(follow))
}

fn smartgain_command(spec: &DeviceSpec) -> Command {
    let inputs: Vec<_> = (0..spec.num_inputs).map(|i| spec.input_key(i)).collect();
    Command::new("smartgain")
        .about("Set input gain automatically: play the loudest part until it is done.")
        .arg_required_else_help(true)
        .arg(
            Arg::new("inputs")
                .num_args(1..)
                .value_parser(PossibleValuesParser::new(inputs))
                .help("Inputs to set. A linked input brings its partner."),
        )
        .arg(
            Arg::new("cancel")
                .long("cancel")
                .action(ArgAction::SetTrue)
                .conflicts_with("inputs")
                .help("Stop Smartgain, or clear a failure. The gain stays as it is."),
        )
}

pub fn command(spec: &DeviceSpec) -> Command {
    let mut parameters = vec![
        "volume", "gain", "mute", "phantom", "link", "rate", "quantum",
    ];
    if spec.has_monitor {
        parameters.push("monitor");
    }
    if spec.has_loopback {
        parameters.push("loopback");
    }
    let sources = match spec.loopback_keys().join(", ") {
        keys if keys.is_empty() => keys,
        keys => format!(" loopback: {keys}."),
    };
    let parameter = Arg::new("parameter")
        .required(true)
        .value_parser(PossibleValuesParser::new(parameters));
    let path = || {
        Arg::new("path")
            .value_parser(value_parser!(PathBuf))
            .help(format!(
                "Default: ~/.config/audient-evo-py/{}/config.json.",
                spec.name
            ))
    };

    Command::new("evoctl")
        .version(env!("CARGO_PKG_VERSION"))
        .about("Audient EVO control. Without a command, opens the graphical interface.")
        .after_help("Commands depend on the device: try --device evo4 --help.")
        .infer_long_args(true)
        .arg(
            Arg::new("device")
                .long("device")
                .short('d')
                .value_parser(DEVICES.map(|s| s.name))
                .global(true)
                .help("Device to control (auto-detected if only one is connected)."),
        )
        .arg(
            Arg::new("demo")
                .long("demo")
                .action(ArgAction::SetTrue)
                .help("Use a fake device; nothing is saved."),
        )
        .subcommand(
            Command::new("get")
                .visible_alias("g")
                .about("Get device param.")
                .arg(parameter.clone())
                .arg(target_arg(spec)),
        )
        .subcommand(
            Command::new("set")
                .visible_alias("s")
                .about("Set device param.")
                .arg(parameter)
                .arg(
                    Arg::new("value")
                        .required(true)
                        .allow_negative_numbers(true)
                        .help(format!(
                            "dB, %, or 0/1.{sources} rate: 44100, 48000, 88200, 96000 or auto."
                        )),
                )
                .arg(target_arg(spec)),
        )
        .subcommand(
            Command::new("status").about("Show all device params.").arg(
                Arg::new("format")
                    .long("format")
                    .short('f')
                    .value_parser(["plain", "json"])
                    .default_value("plain"),
            ),
        )
        .subcommand(
            Command::new("save")
                .about("Save config to file.")
                .arg(path()),
        )
        .subcommand(
            Command::new("load")
                .about("Load and apply config from file.")
                .arg(path()),
        )
        .subcommand(mixer_command(spec))
        .subcommands(spec.has_smartgain.then(|| smartgain_command(spec)))
        .subcommand(
            Command::new("autostart")
                .about("Load the default preset when your session starts.")
                .arg(Arg::new("state").value_parser(PossibleValuesParser::new(["on", "off"]))),
        )
        .subcommand(Command::new("diag").about("Print system and device info for bug reports."))
}

/// Runs a subcommand and returns its exit code, or `None` to open the GUI.
/// `args` excludes the program name.
pub fn run(args: &[String], backend: &Backend, out: &mut dyn Write) -> Option<u8> {
    let globals = Globals::scan(args);
    let resolved = backend.resolve(globals.device);
    // Usage errors and help must not need hardware.
    let spec = globals
        .device
        .or(resolved.as_ref().ok().copied())
        .unwrap_or(&EVO8);
    let mut cmd = command(spec);
    let argv = std::iter::once("evoctl").chain(args.iter().map(String::as_str));
    let usage = |e: clap::Error| {
        let _ = e.print();
        Some(e.exit_code() as u8)
    };
    let matches = match cmd.try_get_matches_from_mut(argv) {
        Ok(m) => m,
        Err(e) => return usage(e),
    };
    let (name, sub) = matches.subcommand()?;
    let action = match Action::parse(spec, name, sub) {
        Ok(a) => a,
        Err(msg) => return usage(cmd.error(ErrorKind::ValueValidation, msg)),
    };

    let result = match action {
        Action::Diag => diag::print(backend, out).map_err(|e| e.to_string()),
        Action::Autostart(state) => autostart_cmd(state, out).map_err(|e| e.to_string()),
        action => resolved
            .and_then(|spec| Ok(Controller::new(spec, backend.connect(spec)?)))
            .map_err(|p| format!("{}. {}", p.title(), p.hint()))
            .and_then(|mut evo| {
                let done = action.run(&mut evo, backend, out);
                done.map_err(|e| describe(&e))
            }),
    };
    Some(match result {
        Ok(()) => 0,
        Err(msg) => {
            eprintln!("error: {msg}");
            1
        }
    })
}

enum Param {
    Volume(Option<usize>),
    Gain(usize),
    Mute(Target),
    Phantom(usize),
    /// Pair of inputs.
    Link(usize),
    Monitor,
    Loopback,
    /// Through PipeWire. Value 0 = automatic.
    Rate,
    /// Through PipeWire. Value 0 = automatic.
    Quantum,
}

enum Action {
    Get(Param),
    Set(Param, f64),
    Mixer(Edit),
    Follow(bool),
    /// Empty: cancel.
    Smartgain(Vec<usize>),
    Status {
        json: bool,
    },
    Save(Option<PathBuf>),
    Load(Option<PathBuf>),
    Autostart(Option<bool>),
    Diag,
}

impl Param {
    fn parse(spec: &DeviceSpec, args: &ArgMatches) -> Result<Self, String> {
        let name = args.get_one::<String>("parameter").unwrap().as_str();
        let target = args.get_one::<String>("target");
        let target = target.and_then(|t| spec.parse_target(t));
        let input = match target {
            Some(Target::Input(i)) => Some(i),
            _ => None,
        };
        let missing = || {
            let keys: Vec<_> = spec
                .targets()
                .filter(|t| name == "mute" || matches!(t, Target::Input(_)))
                .map(|t| spec.target_key(t))
                .collect();
            format!("{name} requires --target/-t <{}>.", keys.join("|"))
        };
        Ok(match name {
            "volume" => Self::Volume(match target {
                Some(Target::Output(i)) if spec.num_output_pairs > 1 => Some(i),
                _ => None,
            }),
            "gain" => Self::Gain(input.ok_or_else(missing)?),
            "mute" => Self::Mute(target.ok_or_else(missing)?),
            "phantom" => Self::Phantom(input.ok_or_else(missing)?),
            "link" => Self::Link(input.ok_or_else(missing)? / 2),
            "loopback" => Self::Loopback,
            "rate" => Self::Rate,
            "quantum" => Self::Quantum,
            _ => Self::Monitor,
        })
    }

    fn parse_value(&self, spec: &DeviceSpec, text: &str) -> Result<f64, String> {
        let level = |name: &str, lo: f64, hi: f64| {
            let msg = format!("{name} must be between {lo:.0} and {hi:.0} dB.");
            let value = text.parse::<f64>().ok();
            value.filter(|v| (lo..=hi).contains(v)).ok_or(msg)
        };
        match self {
            Self::Volume(_) => level("Volume", VOL_MIN, VOL_MAX),
            Self::Gain(_) => level("Gain", spec.gain_min, spec.gain_max),
            Self::Mute(_) | Self::Phantom(_) | Self::Link(_) => match text {
                "0" => Ok(0.0),
                "1" => Ok(1.0),
                _ => Err("value must be 1/0.".into()),
            },
            Self::Loopback => {
                let keys = spec.loopback_keys();
                let source = keys.iter().position(|k| k == text);
                source
                    .map(|i| i as f64)
                    .ok_or(format!("Loopback must be one of {}.", keys.join(", ")))
            }
            Self::Rate => match text {
                "auto" | "0" => Ok(0.0),
                _ => {
                    let rate = text.parse::<u32>().ok().filter(|r| RATES.contains(r));
                    let msg = "Rate must be 44100, 48000, 88200, 96000 or auto.";
                    rate.map(f64::from).ok_or(msg.into())
                }
            },
            Self::Quantum => match text {
                "auto" | "0" => Ok(0.0),
                _ => {
                    let q = text.parse::<u32>().ok().filter(|q| QUANTUMS.contains(q));
                    let msg = "Quantum must be 32, 64, 128, 256, 512, 1024, 2048 or auto.";
                    q.map(f64::from).ok_or(msg.into())
                }
            },
            Self::Monitor => {
                let value = text.parse::<i32>().ok().filter(|v| (0..=100).contains(v));
                value
                    .map(f64::from)
                    .ok_or("Monitor must be an integer between 0 and 100.".into())
            }
        }
    }
}

impl Action {
    fn parse(spec: &DeviceSpec, name: &str, args: &ArgMatches) -> Result<Self, String> {
        let path = || args.get_one::<PathBuf>("path").cloned();
        Ok(match name {
            "get" => Self::Get(Param::parse(spec, args)?),
            "set" => {
                let param = Param::parse(spec, args)?;
                let value = param.parse_value(spec, args.get_one::<String>("value").unwrap())?;
                Self::Set(param, value)
            }
            "status" => Self::Status {
                json: args.get_one::<String>("format").unwrap() == "json",
            },
            "save" => Self::Save(path()),
            "load" => Self::Load(path()),
            "smartgain" => {
                let keys = args.get_many::<String>("inputs").into_iter().flatten();
                let find = |k: &String| (0..spec.num_inputs).find(|i| spec.input_key(*i) == *k);
                Self::Smartgain(keys.filter_map(find).collect())
            }
            "mixer" => match args.subcommand().unwrap() {
                ("follow", args) => Self::Follow(args.get_one::<String>("value").unwrap() == "1"),
                (key, args) => Self::Mixer(Edit::parse(spec, key, args)?),
            },
            "autostart" => Self::Autostart(args.get_one::<String>("state").map(|s| s == "on")),
            _ => Self::Diag,
        })
    }

    fn run(self, evo: &mut Controller, backend: &Backend, out: &mut dyn Write) -> io::Result<()> {
        let spec = evo.spec;
        let store = &backend.store;
        match self {
            Self::Smartgain(inputs) if inputs.is_empty() => {
                evo.stop_smartgain()?;
                writeln!(out, "[SET] Smartgain: stopped")
            }
            Self::Smartgain(inputs) => smartgain(evo, &inputs, out),
            Self::Get(param) => get(param, evo, backend, out),
            Self::Set(param, value) => {
                set(&param, value, evo, backend, out)?;
                // Unknown mixer levels stay as they are.
                if let Param::Link(pair) = param
                    && let Some(old) = store.load_mixer(spec)?
                {
                    let mut mixer = old.clone();
                    mixer.link(pair, value == 1.0);
                    commit(evo, backend, &old, &mixer, Vec::new())?;
                }
                Ok(())
            }
            Self::Status { json: true } => {
                let status = Value::Object(status_json(&evo.status()?, spec));
                writeln!(out, "{}", serde_json::to_string_pretty(&status)?)
            }
            Self::Status { json: false } => write_status(&evo.status()?, spec, out),
            Self::Save(path) => {
                let path = path.unwrap_or_else(|| store.default_preset(spec));
                store.save(evo, &backend.clock, &path)?;
                writeln!(out, "Config saved to {}", path.display())
            }
            Self::Load(path) => {
                let path = path.unwrap_or_else(|| store.default_preset(spec));
                store.load(evo, &backend.clock, &path)?;
                writeln!(out, "Config loaded and applied.")
            }
            Self::Mixer(edit) => edit.run(evo, backend, out),
            Self::Follow(on) => {
                let old = store.load_mixer(spec)?.ok_or_else(unknown_mixer)?;
                let mut mixer = old.clone();
                mixer.follow = on;
                commit(evo, backend, &old, &mixer, Vec::new())?;
                writeln!(out, "[SET] Mixer follow: {}", on_off(on))
            }
            Self::Autostart(_) | Self::Diag => unreachable!("handled before opening the device"),
        }
    }
}

/// Waits until the device is done, up to a minute.
fn smartgain(evo: &mut Controller, inputs: &[usize], out: &mut dyn Write) -> io::Result<()> {
    evo.start_smartgain(inputs)?;
    writeln!(out, "Smartgain listening: play or sing the loudest part.")?;
    out.flush()?;
    let start = std::time::Instant::now();
    loop {
        std::thread::sleep(std::time::Duration::from_millis(100));
        let sg = evo.smartgain()?;
        match sg.phase {
            Phase::Done => {
                for i in (0..sg.inputs.len()).filter(|i| sg.inputs[*i]) {
                    let db = evo.gain(i)?;
                    writeln!(
                        out,
                        "[SET] Smartgain {}: {db:+.0} dB",
                        evo.spec.input_key(i)
                    )?;
                }
                return Ok(());
            }
            Phase::Failed => {
                evo.stop_smartgain()?;
                return Err(io::Error::other(
                    "Smartgain failed: not enough signal. Check the cable, and 48V for condenser mics.",
                ));
            }
            Phase::Idle => return Err(io::Error::other("Smartgain was stopped.")),
            Phase::Choosing | Phase::Listening if start.elapsed().as_secs() >= 60 => {
                evo.stop_smartgain()?;
                return Err(io::Error::other("Smartgain did not finish in a minute."));
            }
            Phase::Choosing | Phase::Listening => {}
        }
    }
}

fn unknown_mixer() -> io::Error {
    io::Error::other("The mixer levels are not known yet. Set the volume of each channel first.")
}

/// Sends `touched` and whatever else changed, then saves.
fn commit(
    evo: &mut Controller,
    backend: &Backend,
    old: &Mixer,
    new: &Mixer,
    mut touched: Vec<Channel>,
) -> io::Result<()> {
    touched.extend(new.changes(old));
    touched.sort_unstable();
    touched.dedup();
    new.send(evo, &touched)?;
    backend.store.save_mixer(evo.spec, new)
}

/// Changes to one mixer channel. `None` keeps the current value.
struct Edit {
    mix: usize,
    channel: usize,
    volume: Option<f64>,
    pans: Vec<Option<f64>>,
    mute: Option<bool>,
    solo: Option<bool>,
}

impl Edit {
    fn parse(spec: &DeviceSpec, key: &str, args: &ArgMatches) -> Result<Self, String> {
        let get = |id: &str, lo: f64, hi: f64| match args.get_one::<f64>(id) {
            Some(v) if v.is_nan() => Err(format!("{id} must be a number.")),
            v => Ok(v.map(|v| v.clamp(lo, hi))),
        };
        let flag = |id: &str| args.get_one::<String>(id).map(|v| v == "1");
        let input = (0..spec.num_inputs).find(|i| spec.input_key(*i) == key);
        let computer = (0..spec.mixer_sources()).find(|i| computer_key(*i) == key);
        let pans = match input {
            Some(_) => vec![get("pan", -100.0, 100.0)?],
            None => vec![get("pan-l", -100.0, 100.0)?, get("pan-r", -100.0, 100.0)?],
        };
        let edit = Self {
            mix: usize::from(*args.get_one::<u8>("mix-output").unwrap()),
            channel: input.unwrap_or_else(|| spec.num_inputs + computer.unwrap()),
            volume: get("volume", MIX_MIN, MIX_MAX)?,
            pans,
            mute: flag("mute"),
            solo: flag("solo"),
        };
        let pan = edit.pans.iter().any(Option::is_some);
        if !pan && edit.volume.is_none() && edit.mute.is_none() && edit.solo.is_none() {
            return Err("Nothing to set. Use --volume, --pan, --mute or --solo.".into());
        }
        Ok(edit)
    }

    fn apply(&self, strip: &mut Strip) {
        strip.volume = self.volume.unwrap_or(strip.volume);
        strip.mute = self.mute.unwrap_or(strip.mute);
        strip.solo = self.solo.unwrap_or(strip.solo);
    }

    fn run(self, evo: &mut Controller, backend: &Backend, out: &mut dyn Write) -> io::Result<()> {
        let spec = evo.spec;
        let shadow = backend.store.load_mixer(spec)?;
        if shadow.is_none() && (self.volume.is_none() || self.solo == Some(true)) {
            return Err(unknown_mixer());
        }
        let old = shadow.unwrap_or_else(|| Mixer::new(spec));
        let mut mixer = old.clone();
        let mix = &mut mixer.mixes[self.mix];
        let mut channels = vec![(self.mix, self.channel)];
        // Linked inputs share everything but pan.
        if self.channel < spec.num_inputs && evo.link(self.channel / 2)? {
            channels.push((self.mix, self.channel ^ 1));
            self.apply(&mut mix[self.channel ^ 1]);
        }
        let strip = &mut mix[self.channel];
        self.apply(strip);
        for (pan, new) in strip.pans.iter_mut().zip(&self.pans) {
            *pan = new.unwrap_or(*pan);
        }
        let strip = strip.clone();

        commit(evo, backend, &old, &mixer, channels)?;

        let key = match self.channel.checked_sub(spec.num_inputs) {
            None => spec.input_key(self.channel),
            Some(pair) => computer_key(pair),
        };
        let pans: Vec<_> = strip.pans.iter().map(|p| format!("{p:+.0}")).collect();
        writeln!(
            out,
            "[SET] Mixer {key} (mix {}): volume={:+.1} dB, pan={}, mute={}, solo={}",
            spec.mix_label(self.mix),
            strip.volume,
            pans.join("/"),
            on_off(strip.mute),
            on_off(strip.solo),
        )
    }
}

fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

fn get(
    param: Param,
    evo: &mut Controller,
    backend: &Backend,
    out: &mut dyn Write,
) -> io::Result<()> {
    let spec = evo.spec;
    match param {
        Param::Rate => {
            let rate = backend.clock.get(spec)?;
            let running = rate.running.map_or("no audio playing".into(), |r| {
                format!("running at {}", rate::label(r))
            });
            let forced = rate.forced.map_or("auto".into(), rate::label);
            writeln!(out, "[GET] Rate: {forced} ({running})")
        }
        Param::Quantum => {
            let rate = backend.clock.get(spec)?;
            let q = rate.quantum.map_or("auto".into(), |q| q.to_string());
            writeln!(out, "[GET] Quantum: {q}")
        }
        Param::Volume(pair) => {
            let pair = pair.unwrap_or(0);
            let db = evo.volume(pair)?;
            let suffix = if spec.num_output_pairs > 1 {
                format!(" (output {})", pair + 1)
            } else {
                String::new()
            };
            let raw = db_to_usb(db);
            writeln!(out, "[GET] Volume{suffix}: {db:+.2} dB  (raw=0x{raw:04X})")
        }
        Param::Gain(i) => {
            let raw = db_to_usb(evo.gain_raw(i)?);
            let db = evo.gain(i)?;
            let key = spec.input_key(i);
            writeln!(out, "[GET] Gain {key}: {db:+.2} dB  (raw=0x{raw:04X})")
        }
        Param::Mute(t) => {
            let on = on_off(evo.mute(t)?);
            writeln!(out, "[GET] Mute {}: {on}", spec.target_key(t))
        }
        Param::Phantom(i) => {
            let on = on_off(evo.phantom(i)?);
            writeln!(out, "[GET] Phantom 48V {}: {on}", spec.input_key(i))
        }
        Param::Link(pair) => {
            let on = on_off(evo.link(pair)?);
            writeln!(out, "[GET] Link {}: {on}", link_name(pair))
        }
        Param::Loopback => {
            let source = evo.loopback()?.map(|i| spec.loopback_keys()[i].clone());
            let source = source.unwrap_or_else(|| "unknown".into());
            writeln!(out, "[GET] Loopback: {source}")
        }
        Param::Monitor => {
            let mix = evo.monitor()?;
            writeln!(out, "[GET] Monitor: {mix}% (0=input, 100=playback)")
        }
    }
}

fn autostart_cmd(state: Option<bool>, out: &mut dyn Write) -> io::Result<()> {
    match state {
        Some(on) => {
            set_autostart(on)?;
            writeln!(out, "[SET] Autostart: {}", on_off(on))
        }
        None => writeln!(out, "[GET] Autostart: {}", on_off(autostart_enabled())),
    }
}

fn link_name(pair: usize) -> String {
    format!("input{}+{}", pair * 2 + 1, pair * 2 + 2)
}

fn set(
    param: &Param,
    value: f64,
    evo: &mut Controller,
    backend: &Backend,
    out: &mut dyn Write,
) -> io::Result<()> {
    let spec = evo.spec;
    let raw = db_to_usb(value);
    let on = value == 1.0;
    match *param {
        Param::Rate => {
            let rate = Some(value as u32).filter(|r| *r > 0);
            backend.clock.set(rate)?;
            let text = rate.map_or("auto".into(), rate::label);
            writeln!(out, "[SET] Rate: {text}, applied when audio starts")
        }
        Param::Quantum => {
            let q = Some(value as u32).filter(|q| *q > 0);
            backend.clock.set_quantum(q)?;
            let text = q.map_or("auto".into(), |q| q.to_string());
            writeln!(out, "[SET] Quantum: {text}")
        }
        Param::Volume(pair) => {
            let pairs = pair.map_or(0..spec.num_output_pairs, |p| p..p + 1);
            for p in pairs {
                evo.set_volume(p, value)?;
            }
            let suffix = pair.map_or(String::new(), |p| format!(" (output {})", p + 1));
            writeln!(
                out,
                "[SET] Volume{suffix}: {value:+.2} dB  (raw=0x{raw:04X})"
            )
        }
        Param::Gain(i) => {
            evo.set_gain(i, value)?;
            let key = spec.input_key(i);
            writeln!(out, "[SET] Gain {key}: {value:+.2} dB  (raw=0x{raw:04X})")
        }
        Param::Mute(t) => {
            evo.set_mute(t, on)?;
            writeln!(out, "[SET] Mute {}: {value}", spec.target_key(t))
        }
        Param::Phantom(i) => {
            evo.set_phantom(i, on)?;
            let key = spec.input_key(i);
            writeln!(out, "[SET] Phantom 48V {key}: {}", on_off(on))
        }
        Param::Link(pair) => {
            evo.set_link(pair, on)?;
            writeln!(out, "[SET] Link {}: {}", link_name(pair), on_off(on))
        }
        Param::Loopback => {
            evo.set_loopback(value as usize)?;
            let source = &spec.loopback_keys()[value as usize];
            writeln!(out, "[SET] Loopback: {source}")
        }
        Param::Monitor => {
            evo.set_monitor(value as i64)?;
            writeln!(out, "[SET] Monitor: {value}% (0=input, 100=playback)")
        }
    }
}

fn write_status(status: &Status, spec: &DeviceSpec, out: &mut dyn Write) -> io::Result<()> {
    for (i, input) in status.inputs.iter().enumerate() {
        writeln!(out, "Input {}:", i + 1)?;
        writeln!(out, "  gain:     {:+.1} dB", input.gain)?;
        writeln!(out, "  mute:     {}", on_off(input.mute))?;
        writeln!(out, "  phantom:  {}", on_off(input.phantom))?;
        let linked = status.links.get(i / 2).is_some_and(|on| *on);
        writeln!(out, "  link:     {}\n", on_off(linked))?;
    }
    for (i, output) in status.outputs.iter().enumerate() {
        if spec.num_output_pairs == 1 {
            writeln!(out, "Main output 1|2:")?;
        } else {
            writeln!(out, "Output {}:", pair_label(i))?;
        }
        writeln!(out, "  volume:   {:+.1} dB", output.volume)?;
        writeln!(out, "  mute:     {}", on_off(output.mute))?;
    }
    if let Some(mix) = status.monitor {
        writeln!(out, "\nMonitor mix: {mix}%")?;
    }
    if let Some(i) = status.loopback {
        writeln!(out, "\nLoopback: {}", spec.loopback_keys()[i])?;
    }
    if let Some(sg) = status.smartgain.as_ref().filter(|s| s.phase != Phase::Idle) {
        writeln!(out, "\nSmartgain: {}", sg.phase.name())?;
    }
    Ok(())
}
