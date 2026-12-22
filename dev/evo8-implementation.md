# EVO 8 Implementation Notes

EVO 8 specifics - hardware differences, USB protocol, mixer matrix, and PipeWire
routing. Read `DESIGN.md` first for the general architecture.

---

## Device Identification

| Field | Value |
|-------|-------|
| USB VID | 0x2708 (Audient) |
| USB PID | 0x0007 |
| Kernel device | `/dev/evo8` |
| Config dir | `~/.config/audient-evo-py/evo8/` |
| Mixer shadow | `~/.config/audient-evo-py/evo8/.mixer-state.json` |

---

## Differences from EVO 4

| Parameter | EVO 4 | EVO 8 |
|-----------|-------|-------|
| USB PID | 0x0006 | 0x0007 |
| Mic/line inputs | 2 | 4 |
| Stereo output pairs | 1 | 2 |
| Gain range | -8 to +50 dB | -8 to +50 dB (Audient's app shows 0 to 58) |
| Mute targets | 3 (in1, in2, output) | 6 (in1-4, output1, output2) |
| USB playback channels | 4 | 6 |
| USB capture channels | 4 | 6 |
| Mixer matrix | 6 × 2 = 12 cross-points | 10 × 4 = 40 cross-points |
| Direct monitor (EU56) | Yes (blend knob) | No (use mixer matrix) |
| ALSA node suffix | (stereo) | `analog-surround-51` |

The USB protocol is the same (same entity IDs, same encoding, same ioctl). The
`DeviceSpec` struct in `src/device.rs` captures the numeric differences, so
`Controller` handles both devices.

---

## USB Interface Layout

Identical to EVO 4. Interface 3 (DFU) is left unclaimed by `snd-usb-audio`, so
`evo_raw` binds to it to obtain a `usb_device` handle. All control transfers go to
endpoint 0 (the global control pipe).

| Interface | Class | Claimed by |
|-----------|-------|------------|
| 0 | Audio Control | snd-usb-audio |
| 1 | Audio Streaming (playback) | snd-usb-audio |
| 2 | Audio Streaming (capture) | snd-usb-audio |
| 3 | DFU | evo_raw.ko |

---

## USB Channel Layout

The EVO 8 exposes **6 channels** in each direction (ALSA 5.1 surround layout,
not 8-channel as the name might imply).

### Playback (host → device)

| USB channels | ALSA position | Function | Mixer source label |
|---|---|---|---|
| CH1 / CH2 | FL / FR | Main output 1+2 | PC 1+2 |
| CH3 / CH4 | FC / LFE | Output 3+4 | PC 3+4 |
| CH5 / CH6 | RL / RR | Loopback output | LOOP-BACK 1+2 |

### Capture (device → host)

| USB channels | ALSA position | Function | PipeWire node |
|---|---|---|---|
| CH1 / CH2 | FL / FR | Mic/line 1+2 | `evo8_mic_1_2` |
| CH3 / CH4 | FC / LFE | Mic/line 3+4 | `evo8_mic_3_4` |
| CH5 / CH6 | RL / RR | Loopback bus output | `evo8_loopback_capture` |

ALSA reports this as `analog-surround-51` (5.1 surround class) because 6 channels
maps to that format. The FL/FR/FC/LFE/RL/RR position names are used directly in
PipeWire loopback modules to target individual channel pairs.

---

## Control Reference

All entity IDs and the ioctl protocol are identical to EVO 4. Only channel counts
and ranges change.

### FU10 - Output Volume (wIndex=0x0A00)

EVO 8 has **two stereo output pairs**. Each pair uses its own FU10 channel numbers:

| Output pair | CN (L) | CN (R) | wValue (L) | wValue (R) |
|---|---|---|---|---|
| OUT 1+2 | 1 | 2 | 0x0201 | 0x0202 |
| OUT 3+4 | 3 | 4 | 0x0203 | 0x0204 |

`set_volume(0, db)` writes to CN 1+2; `set_volume(1, db)` writes to CN 3+4. Both channels of a pair are always written
together (ganged). Range: [-96.0, 0.0] dB.

### FU11 - Input Gain (wIndex=0x0B00)

Four independent input channels (CN 1-4). Register range: **-8 to +50 dB**, as on
EVO 4. CONFIRMED: 55 reads back 50, -10 reads back -8. Audient's app adds 8 to show
0 to 58 (preset `gain="-2048"` = -8 dB). Smartgain may leave 0.5 dB steps.

| Target | CN | wValue |
|---|---|---|
| input1 | 1 | 0x0201 |
| input2 | 2 | 0x0202 |
| input3 | 3 | 0x0203 |
| input4 | 4 | 0x0204 |

### EU56 - Monitor Mix (wIndex=0x3800)

**Not present on EVO 8.** The EVO 4 uses EU56 as a single-knob blend between
direct input monitoring and DAW playback. The EVO 8 has no equivalent register -
monitoring is configured entirely through the mixer matrix (MU60). Any attempt to
read or write EU56 on EVO 8 will STALL. `evoctl get monitor` and
`evoctl set monitor` report an error on EVO 8.

### EU58 - Input Config (wIndex=0x3A00)

**Phantom power** (CS=0): one register per input, CN=0-3 for inputs 1-4.

| Target | CS | CN | wValue |
|---|---|---|---|
| input1 phantom | 0 | 0 | 0x0000 |
| input2 phantom | 0 | 1 | 0x0001 |
| input3 phantom | 0 | 2 | 0x0002 |
| input4 phantom | 0 | 3 | 0x0003 |

**Input mute** (CS=2): CN=0-3 for inputs 1-4. CONFIRMED

| Target | CS | CN | wValue |
|---|---|---|---|
| input1 mute | 2 | 0 | 0x0200 |
| input2 mute | 2 | 1 | 0x0201 |
| input3 mute | 2 | 2 | 0x0202 |
| input4 mute | 2 | 3 | 0x0203 |

CN=4-5 read as 0 but writes STALL: output mutes live in EU59, as on EVO 4.

Payload: 4-byte little-endian boolean (0=unmuted, 1=muted). All 4 bytes must be sent.

**Stereo link** (CS=3): CN=0-3, one flag per input. CONFIRMED

- Writing one input sets both flags of the pair (1+2 or 3+4).
- On linking, the other input takes the gain of the one written.
- While linked, writing gain or mute of one input also changes the other.
- Phantom stays independent.
- Firmware bug: writing gain right after an unmute leaves both inputs silent, while
  mute reads 0. Stuck 14/14 times at 0 ms, 4/14 at 30 ms, 0/14 at 60 ms.
  `Controller::set_mute` waits 100 ms. To recover: mute, wait, unmute.

**Smartgain** (CS=4, CS=5). CONFIRMED, from the computer and from the front panel.

| CS | CN | Content |
|---|---|---|
| 4 | 0-3 | 1 = input chosen for Smartgain |
| 5 | 0 | state: 0 idle, 1 choosing, 2 start, 3 listening, 4 done, 5 failed |

- Start: write state 1, then CS=4 flags, then state 2. The device moves to 3.
- Listening: the device moves FU11 gain itself, for up to ~20 s.
- Done: state 4 for ~1.5 s, then 0. Flags are cleared.
- Failed (not enough signal): state 5 until written 0. Flags are cleared, gain left at -8 dB.
- Cancel: write state 0, then flags 0. The gain stays where it was.
- Pressing the front panel button shows the same states, so `evoctl` follows it.
- CS=5 CN=2-3 read `0xFFFFFFFF`, CN=1 reads 0. Not used.

Do not scan unknown units: reading EU50 locked every transfer until re-plug.

### Clock Source 41 (wIndex=0x2900) - sample rate

UAC2 Clock Source, CS=1 (frequency), 4-byte LE Hz. The official app writes it
(capture in `dev/evo4_app_windows/usbpcap/`). Rates: 44100, 48000, 88200, 96000.

On Linux `snd-usb-audio` sets it when a stream opens, so `evoctl` asks PipeWire:
`pw-metadata -n settings 0 clock.force-rate <Hz>` (0 = automatic). Checked in
`/proc/asound/EVO8/pcm0p/sub0/hw_params` while playing: 96000, 44100, then 48000.

### EU51 - Loopback Source (wIndex=0x3300)

What capture CH5/CH6 record. CS=6, CN=4 (L) and CN=5 (R), 1 byte each. CONFIRMED

| Source | L | R |
|---|---|---|
| PC 1+2 | 6 | 7 |
| PC 3+4 | 8 | 9 |
| LOOP-BACK 1+2 | 10 | 11 |
| Mix 1+2 | 12 | 13 |
| Mix 3+4 | 14 | 15 |

Write both: L alone sometimes does not stick.

### EU59 - Output Config (wIndex=0x3B00)

**Output mute** (CS=1): one flag per channel, both channels of a pair follow. CONFIRMED

| Target | CS | CN | wValue |
|---|---|---|---|
| output1 mute | 1 | 0 (mirrored to 1) | 0x0100 |
| output2 mute | 1 | 2 (mirrored to 3) | 0x0102 |

EU59 CS=0 CN=0-3 mirrors FU10 output volume.

### MU60 - Mixer Unit (wIndex=0x3C00)

See the mixer section below.

---

## Mixer Matrix (MU60) - 10 × 4

The EVO 8 loopback mixer has **10 inputs × 4 outputs = 40 cross-points**.

### Mixer inputs

| in_idx | Source | Type |
|--------|--------|------|
| 0 | Mic/line 1 | Mono |
| 1 | Mic/line 2 | Mono |
| 2 | Mic/line 3 | Mono |
| 3 | Mic/line 4 | Mono |
| 4 | PC 1 (DAW main L) | Mono |
| 5 | PC 2 (DAW main R) | Mono |
| 6 | PC 3 (DAW out 3+4 L) | Mono |
| 7 | PC 4 (DAW out 3+4 R) | Mono |
| 8 | LOOP-BACK L (CH5) | Mono |
| 9 | LOOP-BACK R (CH6) | Mono |

### Mixer outputs

The EVO 8 mixer has **two independent stereo mixer outputs**, one per output pair.
Each mixer output can be mixed independently (e.g. mic 1+2 at full level to
output 0, silent to output 1).

| out_idx | Mixer output | Destination |
|---------|---------|-------------|
| 0 | Output 0 L | OUT1+2 context (loopback / monitoring) |
| 1 | Output 0 R | OUT1+2 context |
| 2 | Output 1 L | OUT3+4 context |
| 3 | Output 1 R | OUT3+4 context |

Cross-referenced from Arduino reference: `output_num=0` ("Main 1+2") maps to
out_idx 0,1 and `output_num=1` ("Main 3+4") maps to out_idx 2,3.

### Cross-point addressing

CN formula (UAC2 standard): `CN = in_idx * num_outputs + out_idx`

With `num_outputs = 4`:

| in_idx | CN (out 0) | CN (out 1) | CN (out 2) | CN (out 3) |
|--------|-----------|-----------|-----------|-----------|
| 0 (mic1) | 0 | 1 | 2 | 3 |
| 1 (mic2) | 4 | 5 | 6 | 7 |
| 2 (mic3) | 8 | 9 | 10 | 11 |
| 3 (mic4) | 12 | 13 | 14 | 15 |
| 4 (PC1) | 16 | 17 | 18 | 19 |
| 5 (PC2) | 20 | 21 | 22 | 23 |
| 6 (PC3) | 24 | 25 | 26 | 27 |
| 7 (PC4) | 28 | 29 | 30 | 31 |
| 8 (loop L) | 32 | 33 | 34 | 35 |
| 9 (loop R) | 36 | 37 | 38 | 39 |

`wValue = (CS=1 << 8) | CN`. Data: 2-byte signed Q8.8 dB, range -128 to +6 dB.
**Write-only** - GET_CUR STALLs. State is tracked in the mixer shadow file.

### Peak meters

`bRequest=0x03` (MEM) on MU60, read only. CONFIRMED

| wValue | Length | Content |
|---|---|---|
| 0 | 20 | peak of the 10 mixer inputs, same order as `in_idx` |
| 1 | 8 | peak of the 4 mixer outputs (not used) |

- 2-byte unsigned LE. `dBFS = 20*log10(raw / 65536)`. Full scale reads 65535.
- Peak since the last read: reading resets it, so a second reader steals peaks.
- Inputs: after gain, before mute.
- Checked against a recording: same values.
- Never write MEM: on Focusrite Scarlett that saves settings to the device.

### Software

- `Controller::set_crosspoint(input, output, db)`: writes one CN.
- `config::Mixer`: channels per mix, with volume, pan, mute, solo. Mix 0 = OUT1+2, mix 1 = OUT3+4.
- `Mixer::send()`: inputs write 2 cross-points (L, R), playback pairs write 4.

---

## PipeWire / WirePlumber Audio Routing

### Device node names

| PipeWire node | Direction | Channels | Source/dest |
|---|---|---|---|
| `alsa_output.usb-Audient_EVO8-00.analog-surround-51` | sink | 6ch | All playback |
| `alsa_input.usb-Audient_EVO8-00.analog-surround-51` | source | 6ch | All capture |
| `evo8_output_3_4` | sink | 2ch | Output 3+4 (FC/LFE) |
| `evo8_loopback_output` | sink | 2ch | Loopback output (RL/RR) |
| `evo8_mic_1_2` | source | 2ch | Mic/line 1+2 (FL/FR) |
| `evo8_mic_3_4` | source | 2ch | Mic/line 3+4 (FC/LFE) |
| `evo8_loopback_capture` | source | 2ch | Loopback bus (RL/RR) |

### How channel splitting works

The raw ALSA sink (`analog-surround-51`) is used directly for main output 1+2 -
applications targeting the default audio output land on FL/FR. WirePlumber's
`51-evo8.conf` disables channel upmixing so audio addressed to FL/FR does not bleed
into FC/LFE/RL/RR.

The `evo8-stereo.conf` PipeWire loopback modules create dedicated stereo sinks and
sources for each remaining channel pair. Each loopback module uses `stream.dont-remix
= true` and explicit `audio.position` to pin to the correct ALSA channels.

Capture modules set `node.passive = true` on the ALSA capture side so they do not
keep the device active when nothing is recording.

### Config files

| File | Installed to |
|---|---|
| `dev/wireplumber/evo8/51-evo8.conf` | `~/.config/wireplumber/wireplumber.conf.d/` |
| `dev/wireplumber/evo8/evo8-stereo.conf` | `~/.config/pipewire/pipewire.conf.d/` |
| `dev/wireplumber/evo8/evo8-setup.sh` | `~/.local/bin/evo8-setup.sh` |
| `dev/wireplumber/evo8/evo8-setup.service` | `~/.config/systemd/user/` |

`evo8-setup.service` runs once at login to set the EVO 8 as the default PulseAudio
sink/source via `pactl`.

---

## DeviceSpec Constants (src/device.rs)

```rust
pub static EVO8: DeviceSpec = DeviceSpec {
    name: "evo8",
    display_name: "EVO 8",
    usb_pid: "0007",
    dev_path: "/dev/evo8",
    num_inputs: 4,
    num_output_pairs: 2,
    gain_min: -8.0,
    gain_max: 50.0,
    mixer_inputs: 10,
    mixer_outputs: 4,
    has_monitor: false,
    has_loopback: true,
    has_meters: true,
    has_smartgain: true,
};
```

---

## Protocol Summary (EVO 8 specific)

| Control | Entity | wValue | wIndex | Payload | Notes |
|---------|--------|--------|--------|---------|-------|
| Output 1+2 volume | FU10 | CS=2, CN=1-2 | 0x0A00 | 2B signed Q8.8 | R/W |
| Output 3+4 volume | FU10 | CS=2, CN=3-4 | 0x0A00 | 2B signed Q8.8 | R/W |
| Input gain (1-4) | FU11 | CS=2, CN=1-4 | 0x0B00 | 2B signed Q8.8, -8 to 50 dB | R/W |
| Smartgain inputs | EU58 | CS=4, CN=0-3 | 0x3A00 | 4B LE bool | R/W |
| Smartgain state | EU58 | CS=5, CN=0 | 0x3A00 | 4B LE, 0-5 | R/W |
| Sample rate | Clock 41 | CS=1, CN=0 | 0x2900 | 4B LE Hz | set by PipeWire |
| Monitor mix | EU56 | - | 0x3800 | - | Not present (use MU60) |
| Phantom (input 1-4) | EU58 | CS=0, CN=0-3 | 0x3A00 | 4B LE bool | R/W |
| Input mute (1-4) | EU58 | CS=2, CN=0-3 | 0x3A00 | 4B LE bool | R/W |
| Output 1+2 mute | EU59 | CS=1, CN=0 | 0x3B00 | 4B LE bool | R/W |
| Output 3+4 mute | EU59 | CS=1, CN=2 | 0x3B00 | 4B LE bool | R/W |
| Stereo link (1-4) | EU58 | CS=3, CN=0-3 | 0x3A00 | 4B LE bool | R/W, sets both of the pair |
| Loopback source | EU51 | CS=6, CN=4-5 | 0x3300 | 1B | R/W |
| Peak meters | MU60 | 0 (MEM request) | 0x3C00 | 20B, 10x unsigned 16-bit | R only, resets |
| Mixer crosspoints | MU60 | CS=1, CN=0-39 | 0x3C00 | 2B signed Q8.8 | W only |
