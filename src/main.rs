use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use evo::backend::Backend;
use evo::cli::{self, Globals};
use evo::config::Store;
use evo::device::EVO8;
use evo::gui;
use evo::transport::MemTransport;

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    match start(&args) {
        Ok(code) => code.into(),
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn start(args: &[String]) -> Result<u8, Box<dyn std::error::Error>> {
    let Globals { device, demo, .. } = Globals::scan(args);
    // Holds demo presets; removed on exit.
    let scratch = demo.then(tempfile::tempdir).transpose()?;
    let backend = match &scratch {
        Some(dir) => {
            let spec = device.unwrap_or(&EVO8);
            Backend::memory(spec, MemTransport::demo(spec), Store(dir.path().into()))
        }
        None => Backend::system()?,
    };
    if let Some(code) = cli::run(args, &backend, &mut io::stdout()) {
        return Ok(code);
    }
    let _lock = if demo {
        None
    } else {
        match acquire_lock(&lock_path())? {
            Some(file) => Some(file),
            None => {
                eprintln!("EVO Control is already running.");
                return Ok(0);
            }
        }
    };
    gui::run(backend, device, demo)
        .map_err(|e| format!("cannot open a window: {e}. For the command line, see --help."))?;
    Ok(0)
}

fn lock_path() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(dir).join("evoctl.lock");
    }
    let uid = unsafe { libc::geteuid() };
    std::env::temp_dir().join(format!("evoctl-{uid}.lock"))
}

/// Returns `Ok(None)` when another GUI instance holds the lock.
fn acquire_lock(path: &Path) -> io::Result<Option<File>> {
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)?;
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        return Ok(Some(file));
    }
    let err = io::Error::last_os_error();
    if err.kind() == io::ErrorKind::WouldBlock {
        Ok(None)
    } else {
        Err(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_instance_lock_blocks_second_holder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("evoctl.lock");
        let first = acquire_lock(&path).unwrap();
        assert!(first.is_some());
        assert!(acquire_lock(&path).unwrap().is_none());
        drop(first);
        assert!(acquire_lock(&path).unwrap().is_some());
    }
}
