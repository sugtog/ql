//! 画面の配色。物理量の色、階級、出力条件とは独立に選ぶ。
pub(crate) type Color = [u8; 3];

pub(crate) fn pixel([r, g, b]: Color) -> u32 {
    u32::from_be_bytes([0, r, g, b])
}

pub(crate) struct Theme {
    pub canvas: Color,
    pub face: Color,
    pub dock: Color,
    pub border: Color,
    pub text: Color,
    pub muted: Color,
    pub accent: Color,
    pub accent_text: Color,
    pub selected: Color,
    pub error: Color,
    pub axis: Color,
    pub tick: Color,
    pub outline: Color,
    pub missing: Color,
}

// Codex の標準テーマを基準に、細い文字用の青は背景との明度差を広げる。
// https://learn.chatgpt.com/docs/reference/settings#appearance
const LIGHT: Theme = Theme {
    canvas: [255; 3],
    face: [255; 3],
    dock: [246; 3],
    border: [129; 3],
    text: [13; 3],
    muted: [94; 3],
    accent: [2, 133, 255],
    accent_text: [0, 95, 191],
    selected: [232, 243, 255],
    error: [168, 45, 43],
    axis: [55; 3],
    tick: [42; 3],
    outline: [82; 3],
    missing: crate::color::MISSING,
};
const DARK: Theme = Theme {
    canvas: [24; 3],
    face: [38; 3],
    dock: [46; 3],
    border: [149; 3],
    text: [255; 3],
    muted: [185; 3],
    accent: [51, 156, 255],
    accent_text: [130, 191, 255],
    selected: [33, 56, 81],
    error: [255, 168, 155],
    axis: [203; 3],
    tick: [220; 3],
    outline: [171; 3],
    missing: crate::color::MISSING,
};

/// 欠測色の上に表示する「No data」の文字色。
pub(crate) const MISSING_TEXT: Color = [45, 58, 71];

/// 陸地マスクはライト・ダーク共通。
pub(crate) const LAND: Color = [0x33; 3];

pub(crate) fn theme(dark: bool) -> &'static Theme {
    if dark { &DARK } else { &LIGHT }
}

/// sRGB の相対輝度。
pub(crate) fn luminance(rgb: Color) -> f64 {
    let [r, g, b] = rgb.map(|v| {
        let v = f64::from(v) / 255.;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ratio(a: Color, b: Color) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_and_blue_controls_stay_legible() {
        for t in [&LIGHT, &DARK] {
            for bg in [t.canvas, t.face, t.selected, t.dock] {
                for fg in [t.text, t.muted, t.accent_text, t.error] {
                    assert!(ratio(fg, bg) >= 4.5, "{fg:?} over {bg:?}");
                }
                assert!(ratio(t.border, bg) >= 3.);
                assert!(ratio(t.accent, bg) >= 3.);
            }
            for ink in [t.axis, t.tick, t.outline] {
                assert!(ratio(ink, t.canvas) >= 4.5);
            }
            assert!(ratio(MISSING_TEXT, t.missing) >= 4.5);
            assert!(t.accent[2] > t.accent[1] && t.accent[1] > t.accent[0]);
        }
    }
}
