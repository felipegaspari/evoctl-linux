# EVO 8 Testing Manual

Help test EVO 8 step-by-step.

## Prerequisites

- Audient EVO 8.
- Run commands from the repository root unless a section says otherwise.
- See `README.md` in root for requirements and install guide. Treat all recommendations except DKMS as requirements.
- If you have more than one EVO connected, add `--device evo8` to `evoctl` commands.

## Install

```bash
# Kernel module
sudo ./kmod/install.sh          # select EVO 8 when prompted
getfacl /dev/evo8               # should list your user
lsmod | grep evo_raw            # should be loaded

# evoctl
./install.sh                    # GUI and CLI

# WirePlumber config (needed to check the mixer by ear)
bash dev/wireplumber/evo8/install.sh
wpctl status | grep -i evo      # should show EVO 8 nodes and defaults
```

## Controls

### Volume - output1

```bash
evoctl get volume
evoctl set volume -20
evoctl get volume
evoctl set volume 0
evoctl get volume
```

### Volume - output2

```bash
evoctl get volume -t output2
evoctl set volume -20 -t output2
evoctl get volume -t output2
evoctl set volume 0 -t output2
evoctl get volume -t output2
```

### Gain - all 4 inputs

```bash
for i in input1 input2 input3 input4; do
  evoctl set gain 29 -t $i && evoctl get gain -t $i
done
```

Expected: each reports ~29 dB. Linked inputs change together: unlink them first.

### Stereo link

```bash
evoctl set link 1 -t input1 && evoctl get link -t input2
evoctl set gain 10 -t input1 && evoctl get gain -t input2
evoctl set link 0 -t input1
```

Expected: input2 is linked and follows the gain of input1.

### Mute - all 6 targets

```bash
for t in input1 input2 input3 input4 output1 output2; do
  evoctl set mute 1 -t $t && evoctl get mute -t $t
  evoctl set mute 0 -t $t && evoctl get mute -t $t
done
```

Expected: each toggles independently; muting output1 should not affect output2.

### Phantom power - all 4 inputs

**WARNING:** Only enable if you have condenser mics or no mics connected. Phantom can damage ribbon mics.

```bash
for i in input1 input2 input3 input4; do
  evoctl set phantom 1 -t $i && evoctl get phantom -t $i
  evoctl set phantom 0 -t $i && evoctl get phantom -t $i
done
```

Expected: each toggles independently.

### Monitor (should fail)

```bash
evoctl set monitor 50
```

Expected: error - EVO 8 has no direct monitor control.

## Mixer

### Basic crosspoint

```bash
evoctl mixer input1 --volume 0 --pan 0
evoctl mixer computer1_2 --volume 0
evoctl mixer computer5_6 --volume -128
```

Expected: mix is present on MIX 1|2.

### Second mixer destination (MIX 3|4 / OUT 3|4)

```bash
evoctl mixer input1 --volume 0 --pan 0 --mix-output 1
evoctl mixer computer1_2 --volume 0 --mix-output 1
evoctl mixer computer3_4 --volume 0 --mix-output 1
```

Expected: mix is present on MIX 3|4.

### Loopback source

```bash
for s in computer1_2 computer3_4 computer5_6 mix1_2 mix3_4; do
  evoctl set loopback $s && evoctl get loopback
done
```

Expected: capture CH5/CH6 record the chosen source.

### Mute, solo, same mix

```bash
evoctl mixer computer1_2 --mute 1    # silent in MIX 1|2, still in MIX 3|4
evoctl mixer computer1_2 --mute 0    # back at the same level
evoctl mixer input1 --solo 1         # only input1 in MIX 1|2
evoctl mixer input1 --solo 0
evoctl mixer follow 1                # MIX 3|4 = MIX 1|2
evoctl mixer follow 0
```

## Status

```bash
evoctl status
evoctl status -f json
```

JSON should show all 4 inputs with `link`, both output pairs, `loopback`, no monitor field.

## Config Save/Load

```bash
evoctl set volume -30
evoctl set gain 25 -t input1
evoctl save
cat ~/.config/audient-evo-py/evo8/config.json

evoctl set volume -10
evoctl set gain 0 -t input1
evoctl load
evoctl status
```

Expected: after load, volume back to -30 dB, gain back to 25 dB.

## Test Suite

Changes each control alone, checks the others did not move, restores settings:

```bash
cargo test --test hardware -- --ignored --test-threads=1 --skip phantom
cargo test --test hardware -- --ignored --test-threads=1 phantom   # 48V, see warning above
```

## Uninstall

```bash
bash dev/wireplumber/evo8/uninstall.sh
sudo ./kmod/uninstall.sh
./uninstall.sh
```

Verify: `wpctl status | grep -i evo` shows nothing, `/dev/evo8` is gone.
