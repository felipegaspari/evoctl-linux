//! Diagnostic info for bug reports.

use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::Command;

use serde_json::{Map, Value, json};

use crate::backend::{Backend, describe};
use crate::config::status_json;
use crate::controller::Controller;
use crate::device::DEVICES;

fn sh(cmd: &str) -> String {
    match Command::new("sh").args(["-c", cmd]).output() {
        Ok(o) => String::from_utf8_lossy(&o.stdout).trim().into(),
        Err(e) => format!("<error: {e}>"),
    }
}

fn lines(cmd: &str) -> Vec<String> {
    sh(cmd).lines().map(String::from).collect()
}

fn file(path: &Path) -> Value {
    match path.metadata() {
        Ok(m) => json!({
            "path": path, "exists": true,
            "mode": format!("{:o}", m.mode()), "uid": m.uid(), "gid": m.gid(),
        }),
        Err(_) => json!({"path": path, "exists": false}),
    }
}

pub fn print(backend: &Backend, out: &mut dyn Write) -> io::Result<()> {
    let mut nodes = Map::new();
    let mut configs = Map::new();
    let mut devices = Map::new();
    for spec in DEVICES {
        nodes.insert(spec.dev_path.into(), file(Path::new(spec.dev_path)));
        configs.insert(spec.name.into(), file(&backend.store.default_preset(spec)));
    }
    for spec in (backend.detect)() {
        let status = backend.connect(spec).map_err(|p| p.title()).and_then(|io| {
            let status = Controller::new(spec, io).status();
            status.map_err(|e| describe(&e))
        });
        let status = match status {
            Ok(s) => json!({"status": status_json(&s, spec)}),
            Err(e) => json!({"error": e}),
        };
        devices.insert(spec.name.into(), status);
    }

    let diag = json!({
        "evoctl": env!("CARGO_PKG_VERSION"),
        "system": {
            "kernel": sh("uname -r"),
            "arch": sh("uname -m"),
            "distro": sh("head -2 /etc/os-release"),
            "session": sh("echo \"$XDG_SESSION_TYPE $XDG_CURRENT_DESKTOP\""),
        },
        "usb": {"lsusb": sh("lsusb -d 2708:"), "dev_nodes": nodes},
        "kmod": {
            "lsmod": sh("lsmod | grep -E '^evo4?_raw'"),
            "dkms": sh("dkms status 2>/dev/null | grep evo"),
        },
        "udev": lines("ls /etc/udev/rules.d/*-evo*.rules 2>/dev/null"),
        "audio": {
            "pipewire": sh("systemctl --user is-active pipewire.service"),
            "wireplumber": sh("systemctl --user is-active wireplumber.service"),
            "wpctl": lines("wpctl status 2>/dev/null | grep -i evo"),
        },
        "files": lines(
            "ls -d ~/.config/pipewire/pipewire.conf.d/evo* \
             ~/.config/wireplumber/wireplumber.conf.d/*evo* \
             ~/.config/wireplumber/wireplumber.conf.d/alsa-soft-mixer.conf \
             ~/.config/systemd/user/evo*.service ~/.local/bin/evo* 2>/dev/null",
        ),
        "devices": devices,
        "saved_configs": configs,
    });
    writeln!(out, "{}", serde_json::to_string_pretty(&diag)?)
}
