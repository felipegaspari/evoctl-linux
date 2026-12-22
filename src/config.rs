//! JSON presets, mixer shadow state, and session autostart in `$XDG_CONFIG_HOME/evoctl/<device>/`.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::controller::{Controller, Input, Output, Status, pan_to_lr};
use crate::device::{DeviceSpec, MIX_MAX, MIX_MIN, Target, source_key};
use crate::rate::Clock;

const PRESET_VERSION: i64 = 1;
const MIXER_VERSION: i64 = 2;

/// One mixer channel: an input, or a stereo pair coming from the computer.
#[derive(Debug, Clone, PartialEq)]
pub struct Strip {
    pub volume: f64,
    /// One pan per source channel: 1 for inputs, 2 for playback pairs.
    pub pans: Vec<f64>,
    pub mute: bool,
    pub solo: bool,
}

/// Software copy of the write-only mixer.
#[derive(Debug, Clone, PartialEq)]
pub struct Mixer {
    /// Channels of each mix, see `DeviceSpec::mixer_channels`.
    pub mixes: Vec<Vec<Strip>>,
    /// Every output plays the first mix. The other mixes keep their settings.
    pub follow: bool,
}

/// (mix, channel)
pub type Channel = (usize, usize);

fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

fn number(value: &Value, key: &str) -> io::Result<Option<f64>> {
    match value.get(key) {
        None => Ok(None),
        Some(v) => match v.as_f64() {
            Some(n) => Ok(Some(n)),
            None => Err(invalid(format!("{key:?} must be a number"))),
        },
    }
}

fn flag(value: &Value, key: &str) -> io::Result<Option<bool>> {
    match value.get(key) {
        None => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(invalid(format!("{key:?} must be true or false"))),
    }
}

fn opt_u32(value: &Value, key: &str) -> io::Result<Option<Option<u32>>> {
    match value.get(key) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(v) => match v.as_u64().and_then(|n| u32::try_from(n).ok()) {
            Some(n) => Ok(Some(if n == 0 { None } else { Some(n) })),
            None => Err(invalid(format!(
                "{key:?} must be a positive integer or null"
            ))),
        },
    }
}

impl Mixer {
    pub fn new(spec: &DeviceSpec) -> Self {
        let strip = |ch| Strip {
            volume: MIX_MIN,
            pans: if ch < spec.num_inputs {
                vec![0.0]
            } else {
                vec![-100.0, 100.0]
            },
            mute: false,
            solo: false,
        };
        let mix: Vec<_> = (0..spec.mixer_channels()).map(strip).collect();
        Self {
            mixes: vec![mix; spec.num_output_pairs],
            follow: false,
        }
    }

    pub fn channels(&self) -> Vec<Channel> {
        let mixes = self.mixes.iter().enumerate();
        mixes
            .flat_map(|(m, mix)| (0..mix.len()).map(move |ch| (m, ch)))
            .collect()
    }

    /// Whether a solo elsewhere in the mix silences this channel.
    pub fn is_soloed_out(&self, (m, ch): Channel) -> bool {
        !self.mixes[m][ch].solo && self.mixes[m].iter().any(|s| s.solo)
    }

    /// What the device must play, after mute, solo and `follow`: (left, right) dB
    /// for each source channel. The device itself only knows levels.
    pub fn levels(&self, (m, ch): Channel) -> Vec<(f64, f64)> {
        let m = if self.follow { 0 } else { m };
        let strip = &self.mixes[m][ch];
        let silent = strip.mute || self.is_soloed_out((m, ch));
        let volume = if silent { MIX_MIN } else { strip.volume };
        strip.pans.iter().map(|p| pan_to_lr(volume, *p)).collect()
    }

    /// Channels to send to go from `old` to `self`.
    pub fn changes(&self, old: &Self) -> Vec<Channel> {
        let mut channels = self.channels();
        channels.retain(|&(m, ch)| {
            self.mixes[m][ch] != old.mixes[m][ch] || self.levels((m, ch)) != old.levels((m, ch))
        });
        channels
    }

    pub fn send(&self, evo: &mut Controller, channels: &[Channel]) -> io::Result<()> {
        let inputs = evo.spec.num_inputs;
        for &(m, ch) in channels {
            let first = ch + ch.saturating_sub(inputs);
            for (i, (left, right)) in self.levels((m, ch)).into_iter().enumerate() {
                evo.set_crosspoint(first + i, m * 2, left)?;
                evo.set_crosspoint(first + i, m * 2 + 1, right)?;
            }
        }
        Ok(())
    }

    /// Call when linking or unlinking a pair of inputs: spreads it over left and right
    /// at the level of the odd input, or centers both again.
    pub fn link(&mut self, pair: usize, on: bool) {
        for mix in &mut self.mixes {
            let odd = pair * 2;
            if on {
                mix[odd + 1] = mix[odd].clone();
            }
            mix[odd].pans = vec![if on { -100.0 } else { 0.0 }];
            mix[odd + 1].pans = vec![if on { 100.0 } else { 0.0 }];
        }
    }

    /// Presets leave solo out: it is a listening aid, not a setting.
    fn to_json(&self, spec: &DeviceSpec, with_solo: bool) -> Value {
        let mut mixes = Map::new();
        for (m, mix) in self.mixes.iter().enumerate() {
            let (mut inputs, mut outputs) = (Map::new(), Map::new());
            for (ch, strip) in mix.iter().enumerate() {
                // `+ 0.0` turns -0.0 into 0.0
                let mut data = match strip.pans[..] {
                    [pan] => json!({"volume": strip.volume + 0.0, "pan": pan + 0.0}),
                    _ => json!({
                        "output_pair": ch - spec.num_inputs, "volume": strip.volume + 0.0,
                        "pan_l": strip.pans[0] + 0.0, "pan_r": strip.pans[1] + 0.0,
                    }),
                };
                data["mute"] = strip.mute.into();
                if with_solo {
                    data["solo"] = strip.solo.into();
                }
                match ch.checked_sub(spec.num_inputs) {
                    None => inputs.insert(spec.input_key(ch), data),
                    Some(pair) => outputs.insert(source_key(pair), data),
                };
            }
            let mix = json!({"mix_output": m, "inputs": inputs, "outputs": outputs});
            mixes.insert(spec.mix_key(m), mix);
        }
        json!({"version": MIXER_VERSION, "follow": self.follow, "mix_outputs": mixes})
    }

    /// Applies the channels present in a mixer JSON and returns them.
    /// Channels this device lacks are skipped.
    fn read_json(&mut self, spec: &DeviceSpec, data: &Value) -> io::Result<Vec<Channel>> {
        let version = data.get("version").unwrap_or(&Value::Null);
        let mixes = data.get("mix_outputs").and_then(Value::as_object);
        let Some(mixes) = mixes.filter(|_| version.as_i64() == Some(MIXER_VERSION)) else {
            return Err(invalid(format!(
                "Unsupported mixer state schema: {version}"
            )));
        };
        self.follow = flag(data, "follow")?.unwrap_or(false);
        let mut found = Vec::new();
        for (m, ch) in self.channels() {
            let (group, key) = match ch.checked_sub(spec.num_inputs) {
                None => ("inputs", spec.input_key(ch)),
                Some(pair) => ("outputs", source_key(pair)),
            };
            let mix = mixes.get(&spec.mix_key(m));
            let Some(r) = mix.and_then(|x| x.get(group)?.get(&key)) else {
                continue;
            };
            let volume = number(r, "volume")?;
            let volume = volume.ok_or_else(|| invalid("mixer channel without \"volume\""))?;
            let pan = |key: &str, default: f64| {
                let pan = number(r, key)?.unwrap_or(default);
                Ok::<_, io::Error>(pan.clamp(-100.0, 100.0))
            };
            self.mixes[m][ch] = Strip {
                volume: volume.clamp(MIX_MIN, MIX_MAX),
                pans: if group == "inputs" {
                    vec![pan("pan", 0.0)?]
                } else {
                    vec![pan("pan_l", -100.0)?, pan("pan_r", 100.0)?]
                },
                mute: flag(r, "mute")?.unwrap_or(false),
                solo: flag(r, "solo")?.unwrap_or(false),
            };
            found.push((m, ch));
        }
        Ok(found)
    }
}

pub fn status_json(status: &Status, spec: &DeviceSpec) -> Map<String, Value> {
    let mut map = Map::new();
    if let Some(m) = status.monitor {
        map.insert("monitor".into(), m.into());
    }
    for (i, Output { volume, mute }) in status.outputs.iter().enumerate() {
        map.insert(spec.output_key(i), json!({"volume": volume, "mute": mute}));
    }
    for (i, input) in status.inputs.iter().enumerate() {
        let Input {
            gain,
            mute,
            phantom,
        } = input;
        let link = status.links.get(i / 2);
        let value = json!({"gain": gain, "mute": mute, "phantom": phantom, "link": link});
        map.insert(spec.input_key(i), value);
    }
    if let Some(i) = status.loopback {
        map.insert("loopback".into(), spec.loopback_keys()[i].clone().into());
    }
    map
}

/// App settings, shared by every device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// Apply the default preset when the app connects.
    pub load_on_open: bool,
}

/// Config directory. Presets are visible `*.json` files; the mixer shadow is hidden.
#[derive(Debug, Clone)]
pub struct Store(pub PathBuf);

impl Store {
    pub fn user() -> io::Result<Self> {
        let base = xdg_config_home()?;
        let dir = base.join("evoctl");
        let legacy = base.join("audient-evo-py");
        if !dir.exists() && legacy.is_dir() {
            let _ = copy_dir_all(&legacy, &dir);
        }
        Ok(Self(dir))
    }

    pub fn dir(&self, spec: &DeviceSpec) -> PathBuf {
        self.0.join(spec.name)
    }

    pub fn default_preset(&self, spec: &DeviceSpec) -> PathBuf {
        self.dir(spec).join("config.json")
    }

    pub fn mixer_file(&self, spec: &DeviceSpec) -> PathBuf {
        self.dir(spec).join(".mixer-state.json")
    }

    fn settings_file(&self) -> PathBuf {
        self.0.join("settings.json")
    }

    /// Missing or unreadable: defaults.
    pub fn settings(&self) -> Settings {
        let data = read_json(&self.settings_file()).unwrap_or(Value::Null);
        let load_on_open = flag(&data, "load_on_open").ok().flatten();
        Settings {
            load_on_open: load_on_open.unwrap_or(true),
        }
    }

    pub fn save_settings(&self, settings: &Settings) -> io::Result<()> {
        let data = json!({"version": 1, "load_on_open": settings.load_on_open});
        write_json(&self.settings_file(), &data)
    }

    /// Path for a preset typed by the user.
    pub fn preset(&self, spec: &DeviceSpec, name: &str) -> io::Result<PathBuf> {
        let name = name.trim();
        if name.is_empty() || name.starts_with('.') || name.contains('/') {
            let msg = "Preset names cannot be empty, start with \".\" or contain \"/\"";
            return Err(io::Error::new(io::ErrorKind::InvalidInput, msg));
        }
        Ok(self.dir(spec).join(format!("{name}.json")))
    }

    /// Preset names, sorted.
    pub fn presets(&self, spec: &DeviceSpec) -> Vec<String> {
        let files = fs::read_dir(self.dir(spec)).into_iter().flatten().flatten();
        let mut names: Vec<_> = files
            .filter_map(|f| f.file_name().into_string().ok())
            .filter(|f| !f.starts_with('.'))
            .filter_map(|f| f.strip_suffix(".json").map(String::from))
            .collect();
        names.sort();
        names
    }

    /// `None` if nothing was saved yet, i.e. the device mixer is unknown.
    pub fn load_mixer(&self, spec: &DeviceSpec) -> io::Result<Option<Mixer>> {
        let path = self.mixer_file(spec);
        if !path.exists() {
            return Ok(None);
        }
        let mut mixer = Mixer::new(spec);
        mixer.read_json(spec, &read_json(&path)?)?;
        Ok(Some(mixer))
    }

    pub fn save_mixer(&self, spec: &DeviceSpec, mixer: &Mixer) -> io::Result<()> {
        write_json(&self.mixer_file(spec), &mixer.to_json(spec, true))
    }

    pub fn save(&self, evo: &mut Controller, clock: &Clock, path: &Path) -> io::Result<()> {
        let mut data = status_json(&evo.status()?, evo.spec);
        data.insert("version".into(), PRESET_VERSION.into());
        if let Some(mixer) = self.load_mixer(evo.spec)? {
            data.insert("mixer".into(), mixer.to_json(evo.spec, false));
        }
        if let Ok(rate) = clock.get(evo.spec) {
            data.insert(
                "pipewire".into(),
                json!({"rate": rate.forced, "quantum": rate.quantum}),
            );
        }
        write_json(path, &data.into())
    }

    /// Validates the whole file, then applies whatever settings it contains.
    pub fn load(&self, evo: &mut Controller, clock: &Clock, path: &Path) -> io::Result<()> {
        let spec = evo.spec;
        let data = read_json(path)?;
        let context = |e: io::Error| invalid(format!("{}: {e}", path.display()));

        let monitor = number(&data, "monitor").map_err(context)?;
        let (pw_rate, pw_quantum) = match data.get("pipewire") {
            Some(pw) => (
                opt_u32(pw, "rate").map_err(context)?,
                opt_u32(pw, "quantum").map_err(context)?,
            ),
            None => (None, None),
        };
        let loopback = match data.get("loopback") {
            Some(v) if spec.has_loopback => {
                let source = spec.loopback_keys().iter().position(|k| v == k.as_str());
                Some(source.ok_or_else(|| context(invalid(format!("unknown loopback {v}"))))?)
            }
            _ => None,
        };
        let mut links = Vec::new();
        for pair in 0..spec.num_inputs / 2 {
            let input = data.get(spec.input_key(pair * 2)).unwrap_or(&Value::Null);
            links.push(flag(input, "link").map_err(context)?);
        }
        let mut targets = Vec::new();
        for target in spec.targets() {
            let Some(d) = data.get(spec.target_key(target)) else {
                continue;
            };
            let level = match target {
                Target::Input(_) => "gain",
                Target::Output(_) => "volume",
            };
            let level = number(d, level).map_err(context)?;
            let mute = flag(d, "mute").map_err(context)?;
            let phantom = flag(d, "phantom").map_err(context)?;
            targets.push((target, level, mute, phantom));
        }
        // An unreadable shadow must not block the preset that replaces it.
        let shadow = self.load_mixer(spec).ok().flatten();
        let old = shadow.unwrap_or_else(|| Mixer::new(spec));
        let mut mixer = old.clone();
        for strip in mixer.mixes.iter_mut().flatten() {
            strip.solo = false;
        }
        let channels = match data.get("mixer") {
            Some(m) => mixer.read_json(spec, m).map_err(context)?,
            None => Vec::new(),
        };

        if let Some(m) = monitor.filter(|_| spec.has_monitor) {
            evo.set_monitor(m.round_ties_even() as i64)?;
        }
        // Before gain and mute: linked inputs share them.
        for (pair, on) in links.into_iter().enumerate() {
            if let Some(on) = on {
                evo.set_link(pair, on)?;
            }
        }
        if let Some(source) = loopback {
            evo.set_loopback(source)?;
        }
        // Outputs first, so a preset that lowers the volume does so before touching gain.
        targets.sort_by_key(|t| matches!(t.0, Target::Input(_)));
        for (target, level, mute, phantom) in targets {
            match (target, level) {
                (Target::Input(i), Some(db)) => evo.set_gain(i, db)?,
                (Target::Output(i), Some(db)) => evo.set_volume(i, db)?,
                _ => {}
            }
            if let Some(on) = mute {
                evo.set_mute(target, on)?;
            }
            if let (Target::Input(i), Some(on)) = (target, phantom) {
                evo.set_phantom(i, on)?;
            }
        }
        if !channels.is_empty() {
            // The device may not match the shadow: send all the preset has.
            let mut send = mixer.changes(&old);
            send.retain(|c| !channels.contains(c));
            send.extend(channels);
            mixer.send(evo, &send)?;
            self.save_mixer(spec, &mixer)?;
        }
        // PipeWire is optional: skip silently on systems without it.
        if let Some(rate) = pw_rate {
            let _ = clock.set(rate);
        }
        if let Some(quantum) = pw_quantum {
            let _ = clock.set_quantum(quantum);
        }
        Ok(())
    }
}

fn xdg_config_home() -> io::Result<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(xdg));
    }
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty());
    let home = home.ok_or_else(|| io::Error::other("HOME is not set"))?;
    Ok(Path::new(&home).join(".config"))
}

fn copy_dir_all(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_all(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn autostart_path() -> io::Result<PathBuf> {
    Ok(xdg_config_home()?.join("autostart/evoctl.desktop"))
}

pub fn autostart_enabled() -> bool {
    autostart_path().is_ok_and(|p| p.exists())
}

pub fn set_autostart(on: bool) -> io::Result<()> {
    let path = autostart_path()?;
    let bin = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("evoctl"));
    set_autostart_at(&path, &bin, on)
}

fn set_autostart_at(path: &Path, bin: &Path, on: bool) -> io::Result<()> {
    if !on {
        return match fs::remove_file(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            res => res,
        };
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let entry = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=EVO Control\n\
         Comment=Load saved Audient EVO settings\n\
         Exec={} load\n\
         NoDisplay=true\n\
         X-GNOME-Autostart-enabled=true\n",
        bin.display()
    );
    fs::write(path, entry)
}

fn read_json(path: &Path) -> io::Result<Value> {
    let named = |e: io::Error| io::Error::new(e.kind(), format!("{}: {e}", path.display()));
    let text = fs::read_to_string(path).map_err(named)?;
    serde_json::from_str(&text)
        .map_err(|e| invalid(format!("{}: invalid JSON: {e}", path.display())))
}

/// Atomic replace, so readers never see a partial file.
fn write_json(path: &Path, data: &Value) -> io::Result<()> {
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty());
    let dir = dir.unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".evoctl-")
        .tempfile_in(dir)?;
    writeln!(tmp, "{}", serde_json::to_string_pretty(data)?)?;
    tmp.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::EVO8;
    use crate::transport::MemTransport;

    #[test]
    fn preset_saves_and_loads_pipewire_and_skips_when_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store(dir.path().to_path_buf());
        let path = store.default_preset(&EVO8);
        let clock = Clock::memory();
        let mut evo = Controller::new(&EVO8, Box::new(MemTransport::demo(&EVO8)));

        clock.set(Some(96000)).unwrap();
        clock.set_quantum(Some(256)).unwrap();
        store.save(&mut evo, &clock, &path).unwrap();

        clock.set(None).unwrap();
        clock.set_quantum(None).unwrap();
        store.load(&mut evo, &clock, &path).unwrap();
        let state = clock.get(&EVO8).unwrap();
        assert_eq!(state.forced, Some(96000));
        assert_eq!(state.quantum, Some(256));

        // Loading on a system without PipeWire must succeed.
        store.load(&mut evo, &Clock::Unavailable, &path).unwrap();
    }

    #[test]
    fn settings_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store(dir.path().to_path_buf());
        assert!(store.settings().load_on_open);
        let off = Settings {
            load_on_open: false,
        };
        store.save_settings(&off).unwrap();
        assert_eq!(store.settings(), off);
        fs::write(dir.path().join("settings.json"), "broken").unwrap();
        assert!(store.settings().load_on_open);
    }

    #[test]
    fn autostart_writes_and_removes_desktop_entry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("autostart/evoctl.desktop");
        let bin = Path::new("/usr/local/bin/evoctl");

        set_autostart_at(&path, bin, true).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("Exec=/usr/local/bin/evoctl load"));

        set_autostart_at(&path, bin, false).unwrap();
        assert!(!path.exists());
        // Removing again is a no-op.
        set_autostart_at(&path, bin, false).unwrap();
    }
}
