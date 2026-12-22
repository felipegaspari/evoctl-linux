# audient-evo-py

Audient EVO (4/8) Linux controller.

Audient software is Win/macOS only. `evoctl` implements the same controls for Linux without interrupting audio flow: a graphical interface and a CLI in one native binary.

**How?** A small kernel module `evo_raw` binds EVO's unused DFU interface to obtain device handle without detaching `snd-usb-audio`.

| EVO 4 | EVO 8 |
|-------|-------|
| ![EVO 4](screenshots/evo4.png) | ![EVO 8](screenshots/evo8.png) |

## Requirements

- `snd-usb-audio` (standard linux kernel audio)
- `linux-headers` (kernel header files) and `make` - to build kernel module
- `dkms` (Dynamic Kernel Module Support) - optional but without it the module stops loading after a kernel update until reinstalled with kmod/install.sh
- `cargo` (Rust >= 1.95) - to build `evoctl`

## Install

### evoctl

```bash
./install.sh   # no sudo
```

Builds the binary and installs for the current user:
- `~/.local/bin/evoctl`
- `EVO Control` launcher and icon

Coming from the Python version: run `pipx uninstall audient-evo` first. Saved
configs are kept and still work.

### Kernel module

Builds and installs kernel module, adds udev rule, loads the module.

Optional steps (prompted by install.sh):
- Install using DKMS (to auto-rebuild after kernel update)
- Setup systemd service for automatic config loading (e.g. system start, device reconnect).

```bash
sudo ./kmod/install.sh
```

Access to `/dev/evo*`: granted to the user logged in at the machine (`uaccess`).
For SSH or headless use, add a rule for your own group, e.g.
`/etc/udev/rules.d/71-evo-group.rules`:

```
SUBSYSTEM=="misc", KERNEL=="evo[48]", GROUP="audio", MODE="0660"
```

### WirePlumber config

EVO 4 needs none - covered by `alsa-ucm-conf >= 1.2.16`. An EVO 8 reference
config lives under [dev/wireplumber/](dev/wireplumber/README.md).

### 96 kHz playback

PipeWire defaults to 48 kHz; to allow native 96 kHz, follow [Arch wiki -
PipeWire: Changing the allowed sample rate(s)](https://wiki.archlinux.org/title/PipeWire#Changing_the_allowed_sample_rate(s)).

## Uninstall

```bash
# Kernel module
sudo ./kmod/uninstall.sh

# evoctl
./uninstall.sh
```

## Usage

### Graphical interface

```bash
evoctl                             # or "EVO Control" in the application menu
evoctl --demo --device evo8        # try it without hardware
```

- Drag a fader or use the wheel. A click alone never moves it.
- Click a value to type it.
- Opening the app changes nothing on the device.

Each channel has two parts:

| Part | Controls | Affects |
|------|----------|---------|
| Top (inputs) | Gain, 48V, Mute | the recording and the mix |
| Bottom | Pan, fader, `M` mute, `S` solo | only what you hear in that mix |

- **Meters**: peak level, -60 to 0 dBFS, EVO 8 only. Inputs show what is recorded, after Gain.
  Grey while the input is muted.
- **Red light** at the end of a meter: it clipped. Stays on until you click it.
- **Output** faders: final volume of the speakers or headphones.
- **Computer** channels: what apps play. `1|2` is the default, normally at 0 dB.
- **Link**: inputs 1+2 or 3+4 become one stereo channel, input 1 left and input 2 right.
- **Loopback records** (EVO 8): what apps get on capture channels 5|6.
- **Monitor mix** (EVO 4): blend of inputs and computer in the output.

EVO 8 has two mixes, one per output. For example, more voice for the singer:

1. `Mix for: Output 1|2`: your mix.
2. `Mix for: Output 3|4`: raise `Input 1`, lower `Computer 1|2`.
3. `3|4 same as 1|2`: both outputs play the first mix. Off: 3|4 gets its own back.

On EVO 4 the mix is only heard in the loopback recording.

| Key | Action |
|-----|--------|
| arrows, `hjkl` | move selection |
| `[` `]` / `{` `}` | adjust by 1 / 5 steps |
| `0`-`9` `.` `-`, `Enter` | type a value |
| `m` | mute: input on Gain, mix on Pan and fader |
| `s` | solo |
| `P` | 48V |
| `Tab` | other mix (EVO 8) |
| `Ctrl+S` / `Ctrl+O` | save / load preset |
| `q` | quit |

### CLI

```bash
evoctl set volume -20             # output volume in dB
evoctl get volume                 # output volume in dB
evoctl set gain 50 -t input1
evoctl set mute 1 -t output
evoctl set phantom 1 -t input1
evoctl set monitor 50              # EVO 4 only - 0=input, 100=playback
evoctl mixer input1 --volume -6 --pan 0
evoctl mixer input1 --mute 1       # only in the mix; keeps the volume
evoctl mixer input1 --solo 1
evoctl mixer computer1_2 --volume 0
evoctl set link 1 -t input1        # stereo-link inputs 1+2
evoctl set loopback mix1_2         # EVO 8 only
evoctl mixer computer3_4 --volume 0 --mix-output 1  # EVO 8 only
evoctl mixer follow 1              # EVO 8 only - 3|4 same as 1|2
evoctl status
evoctl save
evoctl load
evoctl --help
evoctl --device evo4 --help
evoctl --device evo8 --help
evoctl --device evo8 set volume -20  # when multiple devices connected
evoctl diag                        # system info for bug reports
```

Use `--device evo4` or `--device evo8` when more than one EVO is connected.
Use `-t` to target specific controls (for example `-t input3`, `-t output2`).
Volume and gain values are dB. Direct monitor is percent-like, from 0=input to
100=playback. See `evoctl --help` for all options.

Mixer:
- Write-only on the device, so levels are auto-saved to `~/.config/audient-evo-py/`.
- Options left out keep their value.
- `computer1_2`, `computer3_4`, `computer5_6`: what apps play. `output1_2`... also work.
- `--mix-output`: EVO 4 has `0=MIX 3|4`; EVO 8 has `0=MIX 1|2` and `1=MIX 3|4`.

Presets (`evoctl save`, `evoctl load`, or the Save and Load buttons) store
everything except solo.

## Design

See [DESIGN.md](dev/DESIGN.md) for architecture, protocol, and USB entity details.

## Tests

| Command | Needs |
|---------|-------|
| `cargo test` | nothing; hardware tests are skipped |
| `cargo test --test hardware -- --ignored --test-threads=1 --skip phantom` | connected EVO, kernel module; settings are restored |
| `cargo test --test hardware -- --ignored --test-threads=1 phantom` | same, and a safe phantom-power setup |

Screenshots: `cargo run --example screenshots`.

## Related Projects

Partially working, with quirks, written for other platforms, ... - very helpful nonetheless.

- [subsubl/Evo4mixer](https://github.com/subsubl/Evo4mixer)
- [vijay-prema/audient-evo-linux-tools](https://github.com/vijay-prema/audient-evo-linux-tools/tree/main)
- [soerenbnoergaard/evoctl](https://github.com/soerenbnoergaard/evoctl)
- [TheOnlyJoey/MixiD](https://github.com/TheOnlyJoey/MixiD)
- [charlesmulder/alsa-audient-id14](https://github.com/charlesmulder/alsa-audient-id14)
- [r00tman/mymixer](https://github.com/r00tman/mymixer)
- [hoskere/audient-evo8-rp2350](https://github.com/hoskere/audient-evo8-rp2350-arduino/tree/main)

## Notice

Tested with hardware:
- EVO 8: volume, gain, mute, 48V, link, loopback, meters, save/load. Mixer measured on mix 3|4 through loopback: fader, pan, mute, solo. Input faders still need testing - see [dev/EVO8-TESTING.md](dev/EVO8-TESTING.md) if you can help.
- EVO 4: protocol fully tested with the earlier Python version, not yet with this one. Stereo link is untested there, and meters are off.

Open an issue if you own an EVO device and are willing to cooperate.


## License

Public domain. Free for all. Give credit as you see fit :-). See [LICENSE](LICENSE).
