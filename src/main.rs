use std::io;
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
    gui::run(backend, device, demo)
        .map_err(|e| format!("cannot open a window: {e}. For the command line, see --help."))?;
    Ok(0)
}
