use super::*;
use crate::servo_protocol::Choice;
use gpui::{Bounds, Keystroke, Modifiers, MouseButton, NavigationDirection, point, px, size};
use std::sync::mpsc;

fn recording() -> (Surface, Binding, mpsc::Receiver<Command>) {
    let surface = Surface::default();
    let (tx, rx) = mpsc::channel();
    let binding = surface.attach(move |cmd| tx.send(cmd).is_ok());
    (surface, binding, rx)
}

fn select(id: u64) -> Picker {
    Picker::Select {
        id,
        bounds: [6., 12., 84., 21.],
        options: [(17, false), (42, true), (83, false)]
            .into_iter()
            .map(|(id, disabled)| Choice {
                id,
                label: format!("Option {id}"),
                disabled,
            })
            .collect(),
        selected: vec![17],
        multiple: true,
    }
}

#[test]
fn reader_keeps_only_latest_bgra_frame_and_one_outstanding_wake() {
    fn shared<T: Send + Sync>() {}
    shared::<Surface>();
    shared::<Binding>();
    let (surface, binding, _) = recording();
    let (redraw, wake) = async_channel::bounded(1);
    surface.0.lock().unwrap().redraw = Some(redraw.clone());
    binding.frame(image::RgbaImage::new(2, 2));
    assert!(wake.try_recv().is_ok());
    binding.frame(image::RgbaImage::from_pixel(
        1,
        1,
        image::Rgba([19, 23, 61, 127]),
    ));
    binding.set_cursor("pointer");
    assert!(wake.try_recv().is_err());
    let mut state = surface.0.lock().unwrap();
    assert_eq!(
        state.image.as_ref().unwrap().as_bytes(0),
        Some([61, 23, 19, 127].as_slice())
    );
    assert_eq!(state.cursor, CursorStyle::PointingHand);
    state.redraw = Some(redraw);
    drop(state);
    binding.set_cursor("pointer");
    assert!(wake.try_recv().is_err());
    binding.set_cursor("text");
    assert!(wake.try_recv().is_ok());
}

#[test]
fn late_reader_and_old_drop_cannot_replace_a_new_document() {
    let (surface, old, _) = recording();
    old.frame(image::RgbaImage::new(16, 16));
    let binding = surface.attach(|_| true);
    old.set_cursor("pointer");
    old.frame(image::RgbaImage::new(8, 8));
    old.set_enabled(false);
    old.set_ime(Some([2., 3., 4., 5.]));
    drop(old);
    {
        let state = surface.0.lock().unwrap();
        assert!(state.enabled && state.image.is_none() && state.ime.is_none());
        assert_eq!(state.cursor, CursorStyle::Arrow);
    }
    drop(binding);
    assert!(surface.0.lock().unwrap().send.is_none());
}

#[test]
fn theme_is_sent_once_per_visible_change_and_reset_on_rebind() {
    let (surface, _binding, _) = recording();
    {
        let mut state = surface.0.lock().unwrap();
        assert!(state.target(&Command::Visible(true)).is_some());
        assert!(state.target(&Command::Theme(false)).is_some());
        assert!(state.target(&Command::Theme(false)).is_none());
        assert!(state.target(&Command::Visible(false)).is_some());
        assert!(state.target(&Command::Theme(true)).is_none());
        assert!(state.target(&Command::Visible(true)).is_some());
        assert!(state.target(&Command::Theme(true)).is_some());
        assert!(state.target(&Command::Visible(false)).is_some());
        assert!(state.target(&Command::Visible(true)).is_some());
        assert!(state.target(&Command::Theme(true)).is_none());
    }
    let _new = surface.attach(|_| true);
    let mut state = surface.0.lock().unwrap();
    assert!(state.target(&Command::Visible(true)).is_some());
    assert!(state.target(&Command::Theme(true)).is_some());
}

#[test]
fn handoff_rejects_stale_input_and_cancels_a_picker_once() {
    let (surface, binding, rx) = recording();
    let input = [
        Command::Key {
            down: true,
            key: "x".into(),
            code: "KeyX".into(),
            repeat: false,
            clipboard: None,
            modifiers: 0,
        },
        Command::Pointer {
            kind: "down".into(),
            x: 1.,
            y: 3.,
            button: 0,
            buttons: 1,
            modifiers: 0,
        },
        Command::Wheel {
            x: 1.,
            y: 2.,
            dx: 0.,
            dy: 1.,
            modifiers: 0,
        },
        Command::Ime {
            kind: "commit".into(),
            text: "x".into(),
        },
    ];
    binding.set_ime(Some([0., 0., 1., 20.]));
    {
        let mut state = surface.0.lock().unwrap();
        assert!(state.target(&Command::Focus(true)).is_some());
        assert!(input.iter().all(|event| state.target(event).is_some()));
    }
    binding.set_picker(Some(select(7)));
    let pending = surface.0.lock().unwrap().picker.clone().unwrap();
    assert!(
        input
            .iter()
            .all(|event| surface.0.lock().unwrap().target(event).is_none())
    );
    binding.set_enabled(false);
    surface.answer_picker(
        &pending,
        Command::Select {
            id: 7,
            selected: Some(vec![83]),
        },
    );
    assert!(matches!(
        rx.try_recv(),
        Ok(Command::Select {
            id: 7,
            selected: None
        })
    ));
    assert!(rx.try_recv().is_err());
    binding.set_picker(Some(Picker::Color {
        id: 8,
        bounds: [0.; 4],
        rgb: [0; 3],
    }));
    assert!(matches!(
        rx.try_recv(),
        Ok(Command::Color { id: 8, rgb: None })
    ));
    let mut state = surface.0.lock().unwrap();
    assert!(state.target(&Command::Focus(true)).is_none());
    assert!(input.iter().all(|event| state.target(event).is_none()));
    assert!(state.target(&Command::Visible(false)).is_some());
    assert!(state.target(&Command::Focus(false)).is_some());
}

#[test]
fn ime_selection_offsets_and_replacement_use_utf16() {
    let ime = ime::Composition::default();
    ime.mark("a\u{1f41a}b", Some(1..3));
    assert_eq!(ime.range(), 1..3);
    assert_eq!(ime.substring(ime.range()).as_deref(), Some("\u{1f41a}"));
    assert!(ime.substring(1..2).is_none());
    ime.mark("\u{4f60}", None);
    assert_eq!(ime.range(), 1..1);
    ime.clear();
    assert!(!ime.composing());
    assert_eq!(ime.range(), 0..0);
}

#[test]
fn dom_codes_and_modifiers_keep_printed_text_separate_from_shortcuts() {
    let combo = Keystroke {
        modifiers: Modifiers {
            control: true,
            alt: true,
            platform: true,
            shift: true,
            ..Default::default()
        },
        key: "t".into(),
        key_char: None,
    };
    assert_eq!(keyboard::dom_key(&combo), ("T".into(), "KeyT".into(), 15));
    let punctuation = Keystroke {
        modifiers: Modifiers::shift(),
        key: "?".into(),
        key_char: Some("?".into()),
    };
    assert_eq!(
        keyboard::dom_key(&punctuation),
        ("?".into(), "Slash".into(), 8)
    );
    assert_eq!(
        keyboard::dom_key(&Keystroke::parse("tab").unwrap()),
        ("Tab".into(), "Tab".into(), 0)
    );
    assert_eq!(pointer::button(MouseButton::Middle), (1, 4));
    assert_eq!(pointer::button(MouseButton::Right), (2, 2));
    assert_eq!(
        pointer::button(MouseButton::Navigate(NavigationDirection::Forward)),
        (4, 16)
    );
}

#[test]
fn scrolled_viewport_resizes_by_full_device_bounds_only() {
    let frame = Bounds::new(point(px(10.), px(-40.)), size(px(100.), px(120.)));
    let clipped = Bounds::new(point(px(0.), px(0.)), size(px(80.), px(100.)));
    let scrolled = view::Viewport::new(frame, clipped, 1.5);
    assert!(scrolled.is_some());
    assert_eq!(scrolled, view::Viewport::new(frame, frame, 1.5));
    assert_ne!(scrolled, view::Viewport::new(frame, frame, 2.));
    let outside = Bounds::new(point(px(0.), px(80.)), clipped.size);
    assert!(view::Viewport::new(frame, outside, 1.5).is_none());
}

#[cfg(feature = "visual-tests")]
mod gpui_surface {
    use super::*;
    use gpui::{Context, NoopTextSystem, TestApp, Window, div, prelude::*};

    struct Host {
        surface: Surface,
        theme: Theme,
        blocked: bool,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .relative()
                .size_full()
                .child(self.surface.clone().element(self.theme))
                .child(finish_frame(self.blocked))
        }
    }

    #[test]
    fn paint_focus_scroll_picker_and_occlusion_share_the_same_surface() {
        let (surface, binding, rx) = recording();
        let theme = Theme {
            dark: false,
            zh: false,
            ui: 13.,
            prose: 14.,
            reduce_motion: true,
            reduce_transparency: false,
        };
        let mut app = TestApp::with_text_system_and_assets(
            Arc::new(NoopTextSystem::new()),
            Arc::new(crate::ui::Assets),
        );
        app.update(|cx| {
            crate::init_components(cx);
            theme.install(&crate::settings::Settings::default(), cx);
        });
        let mut window = app.open_window(|_, _| Host {
            surface,
            theme,
            blocked: false,
        });
        window.update(|_, window, _| window.activate_window());
        window.draw();
        app.run_until_parked();
        let first: Vec<_> = rx.try_iter().collect();
        assert!(first.iter().any(|c| matches!(c, Command::Visible(true))));
        assert_eq!(
            first
                .iter()
                .filter(|c| matches!(c, Command::Theme(false)))
                .count(),
            1
        );
        window.draw();
        assert!(rx.try_recv().is_err());

        let p = point(px(31.), px(21.));
        window.simulate_click(p, MouseButton::Left);
        window.simulate_scroll(p, point(px(-3.), px(-9.)));
        window.simulate_keystroke("ctrl-c");
        let input: Vec<_> = rx.try_iter().collect();
        assert!(input.iter().any(|c| matches!(c, Command::Focus(true))));
        assert!(
            input
                .iter()
                .any(|c| matches!(c, Command::Pointer { kind, buttons: 1, .. } if kind == "down"))
        );
        assert!(
            input
                .iter()
                .any(|c| matches!(c, Command::Wheel { dx, dy, .. } if *dx == 3. && *dy == 9.))
        );
        assert!(
            input
                .iter()
                .any(|c| matches!(c, Command::Key { code, modifiers: 2, .. } if code == "KeyC"))
        );

        let copy = input
            .iter()
            .find_map(|event| match event {
                Command::Key {
                    clipboard: Some(Clipboard::Copy(id)),
                    ..
                } => Some(*id),
                _ => None,
            })
            .unwrap();
        // A subsequent keystroke can arrive before Servo returns the selection.
        window.simulate_keystroke("right");
        binding.copy(copy, "selected".into());
        binding.copy(copy, "replayed".into());
        window.draw();
        window.simulate_keystroke("ctrl-v");
        assert!(rx.try_iter().any(|c| matches!(c, Command::Key { clipboard:Some(Clipboard::Paste(text)), .. } if text == "selected")));

        binding.set_picker(Some(select(9)));
        window.draw();
        window.simulate_keystrokes("down space enter");
        assert!(rx.try_iter().any(
            |c| matches!(c, Command::Select { id: 9, selected: Some(ids) } if ids == vec![17,83])
        ));

        binding.set_picker(Some(Picker::Color {
            id: 10,
            bounds: [10., 10., 75., 18.],
            rgb: [0; 3],
        }));
        window.draw();
        window.simulate_keystrokes("end down right enter");
        assert!(rx.try_iter().any(|c| matches!(
            c,
            Command::Color {
                id: 10,
                rgb: Some([255, 1, 0])
            }
        )));

        window.simulate_keystroke("f6");
        assert!(rx.try_iter().any(|c| matches!(c, Command::Focus(false))));
        window.simulate_keystroke("ctrl-c");
        assert!(!rx.try_iter().any(|c| matches!(c, Command::Key { .. })));
        window.update(|host, _, cx| {
            host.blocked = true;
            host.theme.dark = true;
            cx.notify();
        });
        window.draw();
        let hidden: Vec<_> = rx.try_iter().collect();
        assert!(hidden.iter().any(|c| matches!(c, Command::Visible(false))));
        assert!(!hidden.iter().any(|c| matches!(c, Command::Theme(_))));
        window.simulate_click(p, MouseButton::Left);
        assert!(!rx.try_iter().any(|c| matches!(c, Command::Pointer { .. })));
        window.update(|host, _, cx| {
            host.blocked = false;
            cx.notify();
        });
        window.draw();
        assert_eq!(
            rx.try_iter()
                .filter(|c| matches!(c, Command::Theme(true)))
                .count(),
            1
        );
    }
}
