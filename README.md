# evoctl-linux

Control Audient **EVO 4** and **EVO 8** audio interfaces from Linux: a graphical app and a command line in one binary.

Audient's own software is Windows/macOS only. `evoctl` changes the same settings over USB while audio keeps playing.

![evoctl with an EVO 8](screenshots/evo8.png)

<details>
<summary>EVO 4 screenshot</summary>

![evoctl with an EVO 4](screenshots/evo4.png)

</details>

## Features

- **Inputs**: gain, 48V phantom power, mute, stereo link.
- **Smartgain** (EVO 8): the device sets input gain while you play, as with its own button.
- **Sample rate & quantum**: 44.1, 48, 88.2 or 96 kHz and PipeWire quantum (32–2048), hidden automatically if PipeWire is not running.
- **Mixer**: level, pan, mute and solo per channel. EVO 8 has a separate mix for each output.
- **Outputs**: volume and mute.
- **Meters** (EVO 8): level of each input and of the computer, with a red light that stays on after clipping.
- **Loopback** (EVO 8): choose what apps record from the loopback channels.
- **Monitor mix** (EVO 4): blend of inputs and computer.
- **Presets**: save and load, or load automatically when the device is connected.
- **Follows the hardware**: changes made on the device show up in the app.
- **Keyboard** control for everything on the screen.

## Device support

| | EVO 4 | EVO 8 |
|---|---|---|
| Gain, 48V, mute, volume, presets | not tested yet with this version | tested |
| Stereo link | not tested yet | tested |
| Mixer | not tested yet with this version | tested with computer channels; input faders not measured yet |
| Loopback source | - | tested |
| Meters | off, not tested | tested; clip light only in simulation |
| Monitor mix | not tested yet with this version | - |
| Smartgain | off, not tested | tested |
| Sample rate | through PipeWire | tested at 44.1, 48, 96 kHz |

The EVO 4 protocol was tested with the [Python project](#credits) this one is based on.

EVO 8 gain: -8 to 50 dB, as the device reports it. Audient's app shows the same range as 0 to 58.

Own an EVO 4? Reports are welcome in the [issues](https://github.com/felipegaspari/evoctl-linux/issues). For EVO 8, see the [testing guide](dev/EVO8-TESTING.md).

## Install

### 1. Requirements

- [Rust](https://rustup.rs) 1.95 or newer
- a C compiler and `make`
- headers for your kernel
- `dkms`, recommended: rebuilds the kernel module after each kernel update

```bash
# Arch
sudo pacman -S --needed rust base-devel dkms linux-headers

# Debian, Ubuntu. Install Rust from https://rustup.rs if the packaged one is too old
sudo apt install build-essential dkms linux-headers-$(uname -r)
```

On Arch, the headers must match your kernel: `linux-lts-headers`, `linux-zen-headers`, `linux-cachyos-headers`...

### 2. App and kernel module

```bash
git clone https://github.com/felipegaspari/evoctl-linux.git
cd evoctl-linux
./install.sh              # app, no sudo
sudo ./kmod/install.sh    # kernel module
```

- `install.sh` installs `~/.local/bin/evoctl` and an **EVO Control** entry in the application menu.
- `kmod/install.sh` asks for your device, and whether to load your saved settings each time it is connected.

### Try it without a device

```bash
evoctl --demo --device evo8
```

### Update

```bash
git pull
./install.sh
```

Run `sudo ./kmod/install.sh` again only if `kmod/` changed.

### Uninstall

```bash
sudo ./kmod/uninstall.sh
./uninstall.sh
```

Presets stay in `~/.config/evoctl/` (`$XDG_CONFIG_HOME/evoctl/`, migrating existing files from `~/.config/audient-evo-py/`). If a default preset (`config.json`) exists, opening the app loads it automatically.

<details>
<summary>Advanced: SSH access, EVO 8 channels in PipeWire</summary>

**SSH or headless use.** Only the user logged in at the machine can open `/dev/evo*`. To allow a group, create `/etc/udev/rules.d/71-evo-group.rules`:

```
SUBSYSTEM=="misc", KERNEL=="evo[48]", GROUP="audio", MODE="0660"
```

**EVO 8 channels.** PipeWire sees one 6-channel device. A [reference config](dev/wireplumber/README.md) splits it into stereo outputs and inputs. EVO 4 needs nothing with `alsa-ucm-conf` 1.2.16 or newer.

**Sample rate for good.** The **Rate** setting lasts until PipeWire restarts. To keep one, see [changing the allowed sample rates](https://wiki.archlinux.org/title/PipeWire#Changing_the_allowed_sample_rate(s)) in the Arch wiki.

</details>

## Using the app

Open **EVO Control** from the menu, or run `evoctl`.

- Drag a fader or use the wheel. A click alone never moves it.
- Click a value to type it.
- Opening the app changes nothing on the device.

Each channel has two parts:

| Part | Controls | Affects |
|------|----------|---------|
| Top (inputs) | Gain, 48V, Mute | the recording and the mix |
| Bottom | Pan, fader, `M` mute, `S` solo | only what you hear in that mix |

- **Computer** channels: what apps play. `1|2` is the default, normally at 0 dB.
- **Output** faders: final volume of speakers or headphones.
- **Link**: inputs 1+2 or 3+4 become one stereo channel.
- **Meters**: peak level from -60 to 0 dBFS. On inputs, what is recorded. Click one to clear its red light.
- **Loopback records**: what apps get on capture channels 5|6.
- **Smartgain** (EVO 8): choose inputs, press **Start**, play the loudest part. Their gain faders turn amber until it is done. Pressing the button on the device works too.
- **Rate & Quantum**: `Auto` lets apps choose. A fixed rate or quantum applies through PipeWire and is saved in presets. Both controls are hidden on systems without PipeWire.

### Two mixes on EVO 8

Each output plays its own mix. For example, more voice for a singer on output 3|4:

1. `Mix for: Output 1|2`: set what you hear.
2. `Mix for: Output 3|4`: raise `Input 1`, lower `Computer 1|2`.

Turn on `3|4 same as 1|2` to hear the first mix on both. Turn it off and 3|4 gets its own back.

On EVO 4 the mix is only heard in the loopback recording. Use **Monitor mix** for what you hear.

### Keyboard

| Key | Action |
|-----|--------|
| arrows, `hjkl` | move selection |
| `[` `]` / `{` `}` | adjust by 1 / 5 steps |
| `0`-`9` `.` `-`, `Enter` | type a value |
| `m` | mute: input on Gain, mix on Pan and fader |
| `s` | solo |
| `P` | 48V |
| `g` | Smartgain on the selected input (EVO 8) |
| `Tab` | other mix (EVO 8) |
| `Ctrl+S` / `Ctrl+O` | save / load preset |
| `q` | quit |

## Command line

```bash
evoctl status                      # everything; add -f json for scripts
evoctl get volume
evoctl set volume -20              # dB, every output
evoctl set volume -20 -t output2   # EVO 8, only output 3|4
evoctl set gain 30 -t input1
evoctl set mute 1 -t input1
evoctl set phantom 1 -t input1     # 48V
evoctl set link 1 -t input1        # inputs 1+2
evoctl set loopback mix1_2         # EVO 8
evoctl set monitor 50              # EVO 4: 0 = inputs, 100 = computer
evoctl set rate 96000              # or 44100, 48000, 88200, auto
evoctl get rate
evoctl set quantum 256             # 32..2048 or auto
evoctl get quantum
evoctl autostart on                # load default preset on login (on|off)

evoctl smartgain input1 input2     # EVO 8: waits, then prints the new gains
evoctl smartgain --cancel

evoctl save                        # default preset, or give a path
evoctl load
```

Mixer:

```bash
evoctl mixer computer1_2 --volume 0
evoctl mixer input1 --volume -6 --pan 0
evoctl mixer input1 --mute 1       # keeps the volume
evoctl mixer input1 --solo 1
evoctl mixer input1 --volume -3 --mix-output 1   # EVO 8, mix 3|4
evoctl mixer follow 1              # EVO 8, 3|4 same as 1|2
```

- Options left out keep their value.
- With both devices connected, add `--device evo4` or `--device evo8`.
- The device cannot report its mixer levels, so `evoctl` remembers the last ones it sent. Set a volume first; pan, mute and solo work after that.

`evoctl --help` lists the options for your device.

## Troubleshooting

| Problem | Try |
|---------|-----|
| "Kernel module not loaded" | `sudo ./kmod/install.sh`. Without `dkms`, repeat after each kernel update. With Secure Boot, the module may need to be signed. |
| "No permission to open /dev/evo..." | Reconnect the device. Over SSH, see *Advanced* above. |
| Linked inputs record silence with mute off | Mute, wait a second, unmute. It is a device bug; `evoctl` avoids it, other software may not. |
| "These levels are not the real ones" | Normal the first time. Set your levels, or press **Send these levels**. |

For anything else, open an [issue](https://github.com/felipegaspari/evoctl-linux/issues) with the output of `evoctl diag`.

## How it works

The Linux audio driver owns the device, so other programs cannot send it settings. `evo_raw`, a small kernel module, attaches to the unused firmware-update (DFU) interface and passes control messages through. Audio is not interrupted.

- [Design and USB protocol](dev/DESIGN.md)
- [EVO 8 details](dev/evo8-implementation.md)

## Development

| Command | Needs |
|---------|-------|
| `cargo test` | nothing; hardware tests are skipped |
| `cargo test --test hardware -- --ignored --test-threads=1 --skip phantom` | connected EVO and kernel module; settings are restored |
| `cargo test --test hardware -- --ignored --test-threads=1 phantom` | same, and nothing connected that 48V could damage |
| `cargo run --example screenshots` | a desktop session |

## Credits

Based on [audient-evo-py](https://github.com/vanzaho/audient-evo-py) by Ivan Hazucha: the kernel module and much of the USB protocol come from there.

Other projects that helped:
[Evo4mixer](https://github.com/subsubl/Evo4mixer),
[audient-evo-linux-tools](https://github.com/vijay-prema/audient-evo-linux-tools),
[evoctl](https://github.com/soerenbnoergaard/evoctl),
[MixiD](https://github.com/TheOnlyJoey/MixiD),
[alsa-audient-id14](https://github.com/charlesmulder/alsa-audient-id14),
[mymixer](https://github.com/r00tman/mymixer),
[audient-evo8-rp2350](https://github.com/hoskere/audient-evo8-rp2350-arduino).

Not affiliated with or endorsed by Audient.

## License

Public domain. See [LICENSE](LICENSE).
