use super::*;

#[test]
fn window_logo_is_an_embedded_icon() {
    assert!(window_icon(false).is_some());
    assert!(window_icon(true).is_some());
}

#[test]
fn slider_drags_keep_the_grab_offset_and_never_draw_a_box() {
    let start = [54., 22.];
    let end = [104., 60.];
    let slider = Pointer::Slider(4.);
    assert_eq!(slider.cursor(false), CursorIcon::Grab);
    assert_eq!(slider.cursor(true), CursorIcon::Grabbing);
    assert_eq!(Pointer::Button.cursor(false), CursorIcon::Pointer);
    assert_eq!(Pointer::Plain.cursor(false), CursorIcon::Default);
    let press = Press {
        start,
        target: slider,
    };
    assert!(press.selection(end, 1.).is_none());
    assert_eq!(press.position(start), [50., 22.]);
    assert_eq!(press.position(end), [100., 60.]);
    for target in [Pointer::Plain, Pointer::Button] {
        assert!(Press { start, target }.selection(end, 1.).is_none());
    }
    let plot = Press {
        start,
        target: Pointer::Plot,
    };
    assert_eq!(plot.selection(end, 1.), Some((start, end)));
    assert!(plot.selection([55., 23.], 1.).is_none());
}

#[test]
fn physical_drag_distinguishes_a_click_from_a_box() {
    assert!(!dragged([1., 2.], [4., 6.], 1.));
    assert!(dragged([1., 2.], [4., 7.], 1.));
    assert!(!dragged([1., 2.], [8., 9.], 2.));
    let mut pixels = vec![0x808080; 1200];
    for dark in [false, true] {
        let colors = theme(dark);
        rectangle(&mut pixels, 40, [36., 23.], [-12., 7.], 1., colors);
        assert_eq!(pixels[7 * 40 + 17], pixel(colors.accent));
        assert_eq!(pixels[11 * 40 + 36], pixel(colors.accent));
        assert_eq!(pixels[11 * 40 + 35], pixel(colors.canvas));
    }
    assert_eq!(pixels[14 * 40 + 22], 0x808080);
    assert_eq!(pixels[14 * 40 + 39], 0x808080);
}

#[test]
fn native_endian_cairo_rgb_has_unused_high_byte() {
    let mut buffer = vec![0; 2];
    let frame = Pixels {
        width: 2,
        height: 1,
        bytes: Arc::new(
            cairo::ImageSurface::create_for_data(
                [0xff1b4ef2_u32, 0x01123456]
                    .into_iter()
                    .flat_map(u32::to_ne_bytes)
                    .collect::<Vec<_>>(),
                cairo::Format::Rgb24,
                2,
                1,
                8,
            )
            .unwrap()
            .take_data()
            .unwrap(),
        ),
    };
    frame.copy_to(&mut buffer).unwrap();
    assert_eq!(buffer, [0x1b4ef2, 0x123456]);
    assert!(frame.copy_to(&mut buffer[..1]).is_err());
}

#[test]
fn named_keys_character_and_modifier_mapping() {
    use winit::keyboard::{Key as W, ModifiersState as M, NamedKey as N};
    let plain = M::empty();
    let pressed = |name, m| translate(&W::Named(name), None, m);
    let letter = |s: &str, m| translate(&W::Character(s.into()), Some(s), m);
    assert_eq!(pressed(N::ArrowRight, plain), Some(Key::Right));
    assert_eq!(pressed(N::Tab, M::SHIFT), Some(Key::BackTab));
    assert_eq!(pressed(N::Space, plain), Some(Key::Char(' ')));
    assert_eq!(letter("p", M::CONTROL), Some(Key::Ctrl('p')));
    assert_eq!(letter("e", M::CONTROL), Some(Key::Ctrl('e')));
    assert_eq!(letter("q", M::CONTROL), Some(Key::Ctrl('q')));
    assert_eq!(letter("C", M::SHIFT), Some(Key::Char('C')));
    assert_eq!(letter("#", M::SHIFT), Some(Key::Char('#')));
    assert_eq!(letter("q", M::SUPER), None);
    assert_eq!(letter("気温", plain), Some(Key::Paste("気温".into())));
}

#[test]
fn ctrl_replacement_keys_do_not_conflict_with_window_paste() {
    use winit::keyboard::{Key as W, ModifiersState as M};
    let paste_modifier = if cfg!(target_os = "macos") {
        M::SUPER
    } else {
        M::CONTROL
    };
    assert!(is_paste(&W::Character("v".into()), paste_modifier));
    assert!(!is_paste(&W::Character("e".into()), M::CONTROL));
    assert!(!is_paste(&W::Character("q".into()), M::CONTROL));
    assert_eq!(
        translate(&W::Character("e".into()), None, M::CONTROL),
        Some(Key::Ctrl('e'))
    );
    assert_eq!(
        translate(&W::Character("q".into()), None, M::CONTROL),
        Some(Key::Ctrl('q'))
    );
}

#[test]
fn editing_only_releases_space_actually_obtained() {
    let mut strip = Strip::default();
    assert_eq!(strip.set(128, 1400, 2000, false), Some(1528));
    strip.resized(1528);
    assert_eq!(strip.set(128, 1528, 2000, false), None);
    assert_eq!(strip.set(138, 1528, 2000, false), Some(1538));
    strip.resized(1538);
    assert_eq!(strip.set(0, 1538, 2000, false), Some(1400));
    strip.resized(1400);
    assert_eq!(strip.set(128, 1400, 1450, false), Some(1450));
    strip.resized(1434);
    assert_eq!(strip.set(0, 1434, 1450, false), Some(1400));
    strip.resized(1400);
    assert_eq!(strip.set(128, 1400, 2000, true), None);
    assert_eq!(strip.set(0, 1400, 2000, false), None);
    assert_eq!(strip.set(128, 1400, 2000, false), Some(1528));
    strip.resized(1400);
    assert_eq!(strip.set(0, 1400, 2000, false), None);
    assert_eq!(strip.set(128, 1400, 1400, false), None);
    assert_eq!(strip.set(0, 1400, 2000, false), None);
}

#[test]
fn completion_before_the_editor_resize_is_acknowledged() {
    let mut strip = Strip::default();
    assert_eq!(strip.set(128, 1400, 2000, false), Some(1528));
    assert_eq!(strip.set(160, 1400, 2000, false), None);
    strip.resized(1528);
    assert_eq!(strip.set(160, 1528, 2000, false), Some(1560));
    strip.resized(1560);
    assert_eq!(strip.set(0, 1560, 2000, false), Some(1400));
}

#[test]
fn history_shortcuts_and_direct_kana_typing() {
    use winit::keyboard::{Key as W, ModifiersState as M};
    for c in ['b', 'f'] {
        let k = W::Character(c.to_string().into());
        assert_eq!(translate(&k, None, M::CONTROL), Some(Key::Ctrl(c)));
        assert_eq!(translate(&k, None, M::empty()), Some(Key::Char(c)));
    }
    let key = |s: &str, code, m| latin_key(&W::Character(s.into()), PhysicalKey::Code(code), m);
    assert_eq!(
        key("り", KeyCode::KeyL, M::empty()),
        Some(W::Character("l".into()))
    );
    assert_eq!(
        key("こ", KeyCode::KeyC, M::SHIFT),
        Some(W::Character("C".into()))
    );
    assert_eq!(
        key("ぁ", KeyCode::Digit3, M::SHIFT),
        Some(W::Character("#".into()))
    );
    assert_eq!(key("a", KeyCode::KeyQ, M::empty()), None);
    assert_eq!(
        key("＋", KeyCode::Semicolon, M::SHIFT),
        Some(W::Character("+".into()))
    );
    assert_eq!(
        key("１", KeyCode::Numpad1, M::empty()),
        Some(W::Character("1".into()))
    );
    assert_eq!(key("＋", KeyCode::Semicolon, M::ALT), None);
}

#[test]
fn maximizing_with_editor_open_releases_reserved_strip() {
    let mut strip = Strip::default();
    assert_eq!(strip.set(128, 1400, 2000, false), Some(1528));
    strip.resized(1528);
    assert_eq!(strip.gained, 128);
    assert_eq!(strip.set(128, 1800, 1800, true), None);
    assert_eq!(strip.gained, 0);
    assert_eq!(strip.set(0, 1800, 1800, true), None);
    assert_eq!(strip.set(128, 1400, 2000, false), Some(1528));
}

#[test]
fn bottom_margin_only_covers_the_missing_extension() {
    for (limit, locked, fixed, extra) in [
        (2100, false, 0, 128),
        (1440, false, 88, 40),
        (1399, false, 128, 0),
        (2100, true, 128, 0),
    ] {
        let mut strip = Strip::default();
        strip.reserve(1400, limit, 128, locked);
        for rows in [80, 128, 0] {
            let height = 1400 + strip.gained;
            let target = strip
                .set(rows, height, strip.limit, locked)
                .unwrap_or(height);
            strip.resized(target);
            strip.reserve(target, limit, 128, locked);
            assert_eq!(strip.fixed, fixed);
            assert_eq!(strip.gained, extra.min(rows));
            assert_eq!(target - strip.gained, 1400);
        }
    }
}
