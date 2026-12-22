//! Regenerates the README images: `cargo run --example screenshots`

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use eframe::egui::{self, ColorImage, Ui, ViewportCommand};
use evo::backend::Backend;
use evo::config::{Mixer, Store};
use evo::controller::Controller;
use evo::device::{DEVICES, DeviceSpec};
use evo::gui::{self, App};
use evo::transport::MemTransport;

type Shot = Arc<Mutex<Option<Arc<ColorImage>>>>;

/// Waits for live values, lets the layout settle, then captures one frame.
struct Capture {
    app: App,
    frames: u32,
    shot: Shot,
    done: Arc<AtomicBool>,
}

impl eframe::App for Capture {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.app.show(ui);
        let ctx = ui.ctx();
        if self.app.is_ready() {
            self.frames += 1;
        }
        if self.frames == 20 {
            let (shot, done) = (self.shot.clone(), self.done.clone());
            ctx.request_screenshot(move |image| {
                *shot.lock().unwrap() = Some(image);
                done.store(true, Ordering::Release);
            });
        }
        if self.done.load(Ordering::Acquire) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        ctx.request_repaint();
    }
}

fn sample_mixer(spec: &DeviceSpec) -> Mixer {
    let mut mixer = Mixer::new(spec);
    for mix in &mut mixer.mixes {
        for (ch, volume) in [(0, -10.0), (spec.num_inputs, -5.0)] {
            mix[ch].volume = volume;
        }
    }
    if spec.num_inputs > 2 {
        mixer.link(0, true);
        mixer.mixes[0][2].volume = -18.0;
        mixer.mixes[0][3].volume = -18.0;
        mixer.mixes[0][3].mute = true;
    }
    mixer
}

fn capture(spec: &'static DeviceSpec) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let store = Store(dir.path().into());
    store.save_mixer(spec, &sample_mixer(spec))?;
    let mem = MemTransport::demo(spec);
    if spec.num_inputs > 2 {
        Controller::new(spec, Box::new(mem.clone())).set_link(0, true)?;
    }
    let backend = Backend::memory(spec, mem, store);
    let shot = Shot::default();
    let output = shot.clone();
    let create = move |cc: &eframe::CreationContext<'_>| {
        Ok(Box::new(Capture {
            app: App::new(&cc.egui_ctx, backend, None, false),
            frames: 0,
            shot,
            done: Arc::default(),
        }) as Box<dyn eframe::App>)
    };
    let mut options = gui::options();
    options.viewport = options.viewport.with_resizable(false);
    eframe::run_native("evoctl", options, Box::new(create))?;

    let image = output.lock().unwrap().take().ok_or("no screenshot")?;
    let [w, h] = image.resolution();
    let bytes = image.pixels().iter().flat_map(egui::Color32::to_array);
    let path = format!("screenshots/{}.png", spec.name);
    image::RgbaImage::from_raw(w as u32, h as u32, bytes.collect())
        .ok_or("bad image size")?
        .save(&path)?;
    println!("{path} {w}x{h}");
    Ok(())
}

/// winit allows one event loop per process, so each image gets its own.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    if let Some(device) = std::env::args().nth(1) {
        return capture(DeviceSpec::by_name(&device).ok_or("unknown device")?);
    }
    for spec in DEVICES {
        let exe = std::env::current_exe()?;
        std::process::Command::new(exe).arg(spec.name).status()?;
    }
    Ok(())
}
