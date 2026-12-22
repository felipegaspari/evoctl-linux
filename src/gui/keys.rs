//! Keyboard shortcuts.

use eframe::egui::{Context, Event, FocusDirection, Key, ViewportCommand};

use super::{App, Channel, Control, Spec, scale};
use crate::controller::Phase;

fn wrap(i: usize, delta: isize, len: usize) -> usize {
    (i as isize + delta).rem_euclid(len as isize) as usize
}

impl App {
    pub(super) fn handle_keys(&mut self, ctx: &Context, now: f64) {
        if self.dialog.is_some() || ctx.egui_wants_keyboard_input() {
            return;
        }
        // Tab and arrows are ours: cancel egui's own focus navigation.
        ctx.memory_mut(|m| m.move_focus(FocusDirection::None));
        let ready = self.is_ready();
        for event in ctx.input(|i| i.events.clone()) {
            match event {
                Event::Text(text) => text.chars().for_each(|c| self.char_key(ctx, c, now)),
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => match key {
                    Key::S if modifiers.command && ready => self.open_save(),
                    Key::O if modifiers.command && ready => self.open_load(),
                    _ if !modifiers.command && !modifiers.alt => self.named_key(key),
                    _ => {}
                },
                _ => {}
            }
            if self.dialog.is_some() {
                break;
            }
        }
    }

    fn named_key(&mut self, key: Key) {
        let Some(spec) = self.spec().filter(|_| self.is_ready()) else {
            return;
        };
        match key {
            Key::Tab if !self.mixer.follow => {
                self.mix = wrap(self.mix, 1, spec.num_output_pairs);
                self.dial.clear();
            }
            Key::Escape => self.dial.clear(),
            Key::Backspace => {
                self.dial.pop();
            }
            Key::Enter => {
                if let Ok(value) = std::mem::take(&mut self.dial).parse() {
                    self.set_value(spec, self.sel, value);
                }
            }
            Key::ArrowLeft => self.navigate(spec, -1, 0),
            Key::ArrowRight => self.navigate(spec, 1, 0),
            Key::ArrowUp => self.navigate(spec, 0, -1),
            Key::ArrowDown => self.navigate(spec, 0, 1),
            _ => {}
        }
    }

    fn char_key(&mut self, ctx: &Context, c: char, now: f64) {
        if c == 'q' {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        let Some(spec) = self.spec().filter(|_| self.is_ready()) else {
            return;
        };
        let channel = self.sel.0;
        let in_mix = !App::mixer_channels(spec, channel).is_empty();
        match c {
            '0'..='9' if self.dial.len() < 8 => self.dial.push(c),
            '.' | ',' if !self.dial.contains('.') && self.dial.len() < 8 => self.dial.push('.'),
            '-' if self.dial.is_empty() => self.dial.push('-'),
            '[' => self.adjust(spec, -1.0),
            ']' => self.adjust(spec, 1.0),
            '{' => self.adjust(spec, -5.0),
            '}' => self.adjust(spec, 5.0),
            'h' => self.navigate(spec, -1, 0),
            'l' => self.navigate(spec, 1, 0),
            'k' => self.navigate(spec, 0, -1),
            'j' => self.navigate(spec, 0, 1),
            // The mute next to the selected control.
            'm' if in_mix && self.sel.1 != Control::Gain => self.toggle_mix_mute(spec, channel),
            'm' => self.toggle_mute(channel),
            's' if in_mix && !self.mixer_guess => self.toggle_solo(spec, channel),
            'g' if spec.has_smartgain && self.smartgain_phase() == Phase::Idle => {
                self.start_smartgain(App::inputs_of(channel));
            }
            'P' => match channel {
                Channel::Input(i) => self.toggle_phantom(i),
                Channel::Pair(_) => {
                    let text = "Linked inputs have separate 48V: use the buttons.";
                    self.notify(text, false, now);
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn navigate(&mut self, spec: Spec, dx: isize, dy: isize) {
        self.dial.clear();
        let (channel, control) = self.sel;
        if dx != 0 {
            let all = self.channels(spec);
            let i = all.iter().position(|c| *c == channel).unwrap_or(0);
            self.select(all[wrap(i, dx, all.len())], control);
        } else {
            let all = channel.controls();
            let i = all.iter().position(|c| *c == control).unwrap_or(0);
            self.sel.1 = all[wrap(i, dy, all.len())];
        }
    }

    fn adjust(&mut self, spec: Spec, steps: f64) {
        let step = scale(spec, self.sel).2;
        self.set_value(spec, self.sel, self.value(spec, self.sel) + steps * step);
    }
}
