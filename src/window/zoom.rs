//! 図の縦横比と入力欄の高さを保ち、現在の画面の作業領域内で拡縮する。
use super::*;
use winit::monitor::MonitorHandle;

const STEP: f64 = 1.125;

pub(super) fn shortcut(key: &LogicalKey, physical: PhysicalKey, m: ModifiersState) -> Option<bool> {
    if !m.intersects(ModifiersState::CONTROL | ModifiersState::SUPER) || m.alt_key() {
        return None;
    }
    match physical {
        PhysicalKey::Code(KeyCode::NumpadAdd) => return Some(true),
        PhysicalKey::Code(KeyCode::NumpadSubtract) => return Some(false),
        _ => {}
    }
    match key {
        LogicalKey::Character(s) => match s.as_str() {
            "+" | "=" | "＋" | "＝" => Some(true),
            "-" | "−" | "－" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn target(
    size: PhysicalSize<u32>,
    scale: f64,
    strip: u32,
    max: Point,
    larger: bool,
) -> PhysicalSize<u32> {
    let w = f64::from(size.width);
    let h = f64::from(size.height.saturating_sub(strip));
    if w == 0. || h == 0. {
        return size;
    }
    let min = (390. * scale / w).max((300. * scale - f64::from(strip)) / h);
    let max = (max[0] / w).min((max[1] - f64::from(strip)) / h);
    let k = if larger {
        STEP.min(max).max(1.)
    } else {
        (1. / STEP).max(min).min(1.)
    };
    if k == 1. {
        return size;
    }
    let round = |length: f64| ((length * k / scale).round() * scale).round() as u32;
    PhysicalSize::new(round(w), round(h) + strip)
}

pub(super) fn work_area(monitor: &MonitorHandle) -> (Point, Point) {
    let pos = monitor.position();
    let size = monitor.size();
    #[cfg(target_os = "macos")]
    {
        use objc2::{msg_send, runtime::AnyObject};
        use objc2_core_foundation::CGRect;
        use winit::platform::macos::MonitorHandleExtMacOS;
        if let Some(screen) = monitor.ns_screen() {
            // SAFETY: ウィンドウと同じメインスレッドで、このモニターの NSScreen を参照。
            let (all, work): (CGRect, CGRect) = unsafe {
                let screen: &AnyObject = &*screen.cast();
                (msg_send![screen, frame], msg_send![screen, visibleFrame])
            };
            let k = monitor.scale_factor();
            let x = work.origin.x - all.origin.x;
            let y = all.origin.y + all.size.height - work.origin.y - work.size.height;
            return (
                [pos.x as f64 + x * k, pos.y as f64 + y * k],
                [work.size.width * k, work.size.height * k],
            );
        }
    }
    (
        [pos.x as f64, pos.y as f64],
        [size.width as f64, size.height as f64],
    )
}

impl Display {
    pub(super) fn zoom(&mut self, larger: bool) -> Result<Option<Event>> {
        let w = &self.window;
        if w.fullscreen().is_some() || self.strip.pending.is_some() {
            return Ok(None);
        }
        let Some(monitor) = w.current_monitor() else {
            return Ok(None);
        };
        let (origin, area) = work_area(&monitor);
        let outer = w.outer_size();
        let limits = [
            area[0] - f64::from(outer.width.saturating_sub(self.size.width)),
            area[1] - f64::from(outer.height.saturating_sub(self.size.height)),
        ];
        let next = target(self.size, self.scale, self.strip.gained, limits, larger);
        if next == self.size {
            return Ok(None);
        }
        if w.is_maximized() {
            w.set_maximized(false);
        }
        if let Ok(pos) = w.outer_position() {
            let place = |a: i32, old: u32, new: u32, i: usize| {
                let center = f64::from(a) + (f64::from(old) - f64::from(new)) * 0.5;
                center
                    .clamp(origin[i], origin[i] + (limits[i] - f64::from(new)).max(0.))
                    .round() as i32
            };
            w.set_outer_position(PhysicalPosition::new(
                place(pos.x, self.size.width, next.width, 0),
                place(pos.y, self.size.height, next.height, 1),
            ));
        }
        if let Some(actual) = w.request_inner_size(next) {
            return self.resize(actual, self.scale);
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_aspect_and_strip_in_work_area() {
        let size = PhysicalSize::new(1600, 1120);
        let max = [1800., 1300.];
        let up = target(size, 2., 120, max, true);
        assert_eq!(up, PhysicalSize::new(1800, 1246));
        assert_eq!(target(up, 2., 120, max, true), up);
        assert_eq!(target(up, 2., 120, max, false), size);
        let mut smallest = size;
        for _ in 0..20 {
            smallest = target(smallest, 2., 120, max, false);
        }
        assert_eq!(smallest.width, 780);
        assert!((smallest.height as f64 - 120. - 780. / 1.6).abs() < 2.);
    }

    #[test]
    fn command_control_and_numpad() {
        use ModifiersState as M;
        let key = |s: &str, code, m| {
            shortcut(&LogicalKey::Character(s.into()), PhysicalKey::Code(code), m)
        };
        for m in [M::CONTROL, M::SUPER] {
            assert_eq!(key("=", KeyCode::Equal, m), Some(true));
            assert_eq!(key("+", KeyCode::Semicolon, m | M::SHIFT), Some(true));
            assert_eq!(key("-", KeyCode::Minus, m), Some(false));
            assert_eq!(key("", KeyCode::NumpadAdd, m), Some(true));
            assert_eq!(key("", KeyCode::NumpadSubtract, m), Some(false));
        }
        assert_eq!(key("-", KeyCode::Minus, M::empty()), None);
    }
}
