//! Servo delivers pixels on the reader thread. GPUI owns the texture, focus
//! and hit testing for as long as the corresponding element is mounted.
mod ime;
mod keyboard;
mod picker;
mod pointer;
mod view;

use crate::{
    servo_protocol::{Clipboard, Command, MAX_MESSAGE, Picker},
    ui::Theme,
};
use gpui::{CursorStyle, EntityId, IntoElement, RenderImage};
use std::sync::{Arc, Mutex};

pub(crate) use view::{finish_frame, notification_overlay, owns_navigation, publish};

type SendCommand = dyn Fn(Command) -> bool + Send + Sync;

#[derive(Default)]
struct State {
    generation: u64,
    send: Option<Arc<SendCommand>>,
    enabled: bool,
    image: Option<Arc<RenderImage>>,
    cursor: CursorStyle,
    ime: Option<[f32; 4]>,
    picker: Option<Arc<Picker>>,
    focused: bool,
    copy_request: Option<u64>,
    copied: Option<String>,
    focus_requested: bool,
    hidden: bool,
    sent_theme: Option<bool>,
    owner: Option<EntityId>,
    redraw: Option<async_channel::Sender<()>>,
}

impl State {
    // One wake per draw, even if the reader outruns the display. A closed
    // receiver belongs to a view GPUI has already unmounted.
    fn wake(&mut self) {
        if let Some(redraw) = self.redraw.take() {
            let _ = redraw.try_send(());
        }
    }

    // A frame's listeners can outlive handoff to an agent, a modal picker,
    // or an IME field. Recheck authority at the point of dispatch.
    fn target(&mut self, command: &Command) -> Option<Arc<SendCommand>> {
        if matches!(command, Command::Focus(false) | Command::Visible(false)) {
            self.copy_request = None;
            self.copied = None;
        }
        match command {
            Command::Visible(visible) => self.hidden = !visible,
            Command::Focus(false) => self.focused = false,
            Command::Resize { .. } => {}
            Command::Theme(dark) => {
                // A tab can be mounted in a new GPUI subtree without replacing
                // its renderer. Only a new binding needs the initial theme.
                if self.hidden || self.sent_theme.replace(*dark) == Some(*dark) {
                    return None;
                }
            }
            _ if !self.enabled || self.hidden => return None,
            Command::Ime { kind, .. } if kind == "cancel" => {}
            _ if self.picker.is_some() => return None,
            Command::Focus(true) => self.focused = true,
            Command::Key { .. } if !self.focused => return None,
            Command::Key {
                down: true,
                clipboard: Some(Clipboard::Copy(id)),
                ..
            } => self.copy_request = Some(*id),
            Command::Ime { .. } if !self.focused || self.ime.is_none() => return None,
            _ => {}
        }
        self.send.clone()
    }
}

#[derive(Clone, Default)]
pub(crate) struct Surface(Arc<Mutex<State>>);

pub(crate) struct Binding {
    surface: Surface,
    generation: u64,
}

impl Surface {
    pub(crate) fn attach(&self, send: impl Fn(Command) -> bool + Send + Sync + 'static) -> Binding {
        let mut state = self.0.lock().unwrap();
        let generation = state.generation + 1;
        state.wake();
        let next = State {
            generation,
            send: Some(Arc::new(send)),
            enabled: true,
            focus_requested: state.send.is_none() && state.focus_requested,
            ..Default::default()
        };
        let old = std::mem::replace(&mut *state, next);
        drop(state);
        drop(old);
        Binding {
            surface: self.clone(),
            generation,
        }
    }

    pub(crate) fn element(self, theme: Theme) -> impl IntoElement {
        view::Element {
            surface: self,
            theme,
        }
    }

    pub(crate) fn overlay(self, radius: f32, modal: bool) -> impl IntoElement {
        view::overlay(Some(self), radius, modal)
    }

    pub(crate) fn focus(&self) {
        let mut state = self.0.lock().unwrap();
        if state.enabled || state.send.is_none() {
            state.focus_requested = true;
            state.wake();
        }
    }

    // The callback enqueues IPC. It can report a closed renderer or synchronously
    // deliver state changes, so never invoke it with the surface lock held.
    fn dispatch(&self, generation: u64, send: &SendCommand, command: Command) {
        if !send(command) {
            self.disconnect(generation);
        }
    }

    fn cancel_picker(&self, generation: u64) {
        let pending = {
            let mut state = self.0.lock().unwrap();
            if state.generation != generation {
                return;
            }
            let Some(picker) = state.picker.take() else {
                return;
            };
            state.wake();
            state.send.clone().map(|send| (send, picker))
        };
        if let Some((send, picker)) = pending {
            self.dispatch(generation, &*send, picker::cancel(&picker));
        }
    }

    fn answer_picker(&self, request: &Arc<Picker>, answer: Command) {
        let (generation, send, command) = {
            let mut state = self.0.lock().unwrap();
            if !state
                .picker
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, request))
            {
                return;
            }
            state.picker = None;
            state.wake();
            let command = if state.enabled && state.focused && !state.hidden {
                answer
            } else {
                picker::cancel(request)
            };
            (state.generation, state.send.clone(), command)
        };
        if let Some(send) = send {
            self.dispatch(generation, &*send, command);
        }
    }

    fn disconnect(&self, generation: u64) {
        let mut state = self.0.lock().unwrap();
        if state.generation == generation && state.send.is_some() {
            state.wake();
            let old = std::mem::replace(
                &mut *state,
                State {
                    generation,
                    ..Default::default()
                },
            );
            drop(state);
            drop(old);
        }
    }
}

impl Binding {
    fn update(&self, change: impl FnOnce(&mut State) -> bool) {
        let mut state = self.surface.0.lock().unwrap();
        if state.generation == self.generation && state.send.is_some() && change(&mut state) {
            state.wake();
        }
    }

    pub(crate) fn frame(&self, image: image::RgbaImage) {
        {
            let state = self.surface.0.lock().unwrap();
            if state.hidden || state.generation != self.generation || state.send.is_none() {
                return;
            }
        }
        let frame = crate::servo_protocol::frame_to_bgra(image);
        let mut frame = Some(Arc::new(RenderImage::new([frame])));
        self.update(|state| {
            if state.hidden {
                return false;
            }
            // Drop the previous frame after releasing the lock.
            std::mem::swap(&mut state.image, &mut frame);
            true
        });
    }

    pub(crate) fn set_enabled(&self, enabled: bool) {
        self.update(|state| {
            if !enabled {
                state.focus_requested = false;
                state.copy_request = None;
                state.copied = None;
            }
            std::mem::replace(&mut state.enabled, enabled) != enabled
        });
        if !enabled {
            self.surface.cancel_picker(self.generation);
        }
    }

    pub(crate) fn copy(&self, id: u64, text: String) {
        self.update(|state| {
            if state.copy_request != Some(id)
                || !state.focused
                || !state.enabled
                || state.hidden
                || text.len() > MAX_MESSAGE
            {
                return false;
            }
            state.copy_request = None;
            state.copied = Some(text);
            true
        });
    }

    pub(crate) fn set_cursor(&self, name: &str) {
        let cursor = pointer::cursor(name);
        self.update(|state| std::mem::replace(&mut state.cursor, cursor) != cursor);
    }

    pub(crate) fn set_ime(&self, bounds: Option<[f32; 4]>) {
        let bounds = bounds.filter(|[x, y, w, h]| {
            x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite() && *w >= 0. && *h >= 0.
        });
        self.update(|state| std::mem::replace(&mut state.ime, bounds) != bounds);
    }

    pub(crate) fn set_picker(&self, picker: Option<Picker>) {
        let mut rejected = None;
        self.update(|state| {
            if let Some(request) = picker {
                if !state.enabled || !state.focused || state.hidden || !picker::valid(&request) {
                    rejected = state.send.clone().map(|send| (send, request));
                    return false;
                }
                state.picker = Some(Arc::new(request));
                true
            } else {
                state.picker.take().is_some()
            }
        });
        if let Some((send, request)) = rejected {
            self.surface
                .dispatch(self.generation, &*send, picker::cancel(&request));
        }
    }
}

impl Drop for Binding {
    fn drop(&mut self) {
        self.surface.disconnect(self.generation);
    }
}

#[cfg(test)]
mod tests;
