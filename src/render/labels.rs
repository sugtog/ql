//! 値と単位の重複を避け、軸に現れない情報だけを図の上に置く。
mod date;

use super::{
    Pen,
    geometry::{Geometry, Rect},
    names::Label,
    rgb,
};
use crate::{
    analysis::Analysis,
    model::Meta,
    projection::Projection,
    text::{Fonts, Output},
    time::{Calendar, Stamp},
    view::{Axis, Frame, Operation, Pick, View},
};
use anyhow::Result;
use cairo::Context;

const TITLE: f64 = 19.;
const COORD: f64 = 17.;
const TICK: f64 = 14.;

pub use crate::units::display as unit;
pub fn value_unit(m: &Meta, op: Operation) -> String {
    if op == Operation::Anomaly && crate::color::classify(m) == crate::color::Kind::Temperature {
        "K".into()
    } else {
        unit(&m.units)
    }
}
pub fn number(x: f64) -> String {
    if x == 0. {
        return "0".into();
    }
    if x.abs() < 0.0001 || x.abs() > 999_999. {
        return format!("{x:.3e}");
    }
    format!("{x:.5}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .into()
}
pub fn degree(x: f64, lon: bool) -> String {
    let x = crate::commands::decimal_angle(x);
    let mut v = if lon {
        (x + 180.).rem_euclid(360.) - 180.
    } else {
        x
    };
    if v.abs() < 1e-7 {
        v = 0.
    }
    let suffix = match v {
        0. => "",
        _ if lon && (v.abs() - 180.).abs() < 1e-7 => "",
        _ if lon && v > 0. => "E",
        _ if lon => "W",
        _ if v > 0. => "N",
        _ => "S",
    };
    format!("{}°{suffix}", number(v.abs()))
}
pub use super::names::name;
pub fn level(m: &Meta, i: usize) -> String {
    let bounds = m.bounds_z.get(i).filter(|_| {
        m.variant
            .split(',')
            .next()
            .is_some_and(|kind| kind.contains("Layer"))
    });
    let z = if let Some([lo, hi]) = bounds {
        format!("{}–{}", number(*lo), number(*hi))
    } else {
        number(m.levels[i])
    };
    format!("{z} {}", unit(&m.z_unit)).trim().into()
}
pub(super) fn coordinate(m: &Meta, axis: Axis, i: usize, op: Operation) -> String {
    match axis {
        Axis::Lon => degree(m.lon[i], true),
        Axis::Lat => degree(m.lat[i], false),
        Axis::Time => date::label(m, i, op),
        Axis::Z => level(m, i),
    }
}
pub fn fixed(m: &Meta, v: &View, axis: Axis) -> String {
    if v.varies(axis)
        || axis == Axis::Z && m.levels.is_empty()
        || axis == Axis::Time && m.times.is_empty()
    {
        return String::new();
    }
    // 積分区間の端は格子点間に置ける。読み込んだ両端の標本で代用しない。
    if let Analysis::Integral {
        axis: a,
        bounds: [lo, hi],
    } = v.analysis
        && a == axis
    {
        return match axis {
            Axis::Lon if (hi - lo).abs() == 360. => "0°–360°".into(),
            Axis::Lon | Axis::Lat => {
                let lon = axis == Axis::Lon;
                format!("{}–{}", degree(lo, lon), degree(hi, lon))
            }
            Axis::Z => format!("{}–{} {}", number(lo), number(hi), unit(&m.z_unit)),
            Axis::Time => date::interval(m, [lo, hi], v.op),
        };
    }
    match v.pick(axis) {
        Pick::Point(i) => coordinate(m, axis, i, v.op),
        Pick::Mean(a, b) => format!(
            "mean {} – {}",
            coordinate(m, axis, a, v.op),
            coordinate(m, axis, b, v.op)
        ),
    }
}
pub fn when(m: &Meta, v: &View) -> String {
    fixed(m, v, Axis::Time)
}
fn location(m: &Meta, v: &View) -> String {
    let lon = fixed(m, v, Axis::Lon);
    let lat = fixed(m, v, Axis::Lat);
    let text = if lon.is_empty() {
        lat
    } else if lat.is_empty() {
        lon
    } else {
        let second = if lon.starts_with("mean ") {
            lat.trim_start_matches("mean ")
        } else {
            &lat
        };
        format!("{lon}, {second}")
    };
    text.replace(" – ", "–")
}
pub fn title(frame: &Frame, fields: &[Meta]) -> String {
    let mut text = heading_text(frame, fields, name).text;
    let location = location(&fields[frame.view.var], &frame.view);
    if !location.is_empty() {
        text.push_str("   ");
        text.push_str(&location);
    }
    text
}
fn heading_text(frame: &Frame, fields: &[Meta], label: fn(&Meta) -> String) -> Label {
    let v = &frame.view;
    let m = &fields[v.var];
    let mut title = Label::default();
    let converted = crate::units::converted_name(m, v, v.var);
    if v.analysis.derived() {
        title.derived(v, fields, label);
    } else if v.mode == crate::view::Mode::Wind
        && let Some([a, b]) = v.wind
    {
        title.wind(&fields[a], &fields[b]);
    } else if let Some(name) = converted {
        // 換算後の量名と単位を組にする。ファイル中の識別子とその書体は保つ。
        let target = Meta {
            name: m.name.clone(),
            long_name: if crate::color::anomaly(m) {
                format!("{name} anomaly")
            } else {
                name.into()
            },
            ..Default::default()
        };
        title.field(&target, label);
    } else {
        title.field(m, label);
    }
    if v.series || v.mode == crate::view::Mode::Lines || converted.is_some() {
        let unit = crate::units::unit(m, v, v.var);
        if !unit.is_empty() {
            title.text.push_str(&format!(" [{unit}]"));
        }
    }
    let formula = crate::units::formula(v);
    if !formula.is_empty() {
        title.text.push_str("   ");
        let pos = title.text.len();
        title.italic.extend(
            formula
                .match_indices('x')
                .map(|(i, _)| pos + i..pos + i + 1),
        );
        title.text.push_str(&formula);
    }
    if let Some(i) = v.overlay {
        let over = &fields[i];
        title.text.push_str("  ·  ");
        title.field(over, label);
        if !over.units.is_empty() {
            title
                .text
                .push_str(&format!(" [{}]", crate::units::unit(over, v, i)))
        }
    }
    if let Some([a, b]) = v.wind
        && v.mode != crate::view::Mode::Wind
    {
        title.text.push_str("  ·  ");
        title.wind(&fields[a], &fields[b])
    }
    // メンバーや初期値を選んだ系列は、保存後も識別できるようにする。
    let series = super::names::series(fields, v.var);
    if !series.is_empty() && !series.contains('/') {
        title.text.push_str(&format!("   {series}"))
    }
    if let Some(r) = v.resample {
        title
            .text
            .push_str(&format!("  {} {}", r.interval, r.method));
    }
    if v.op != Operation::Raw {
        let text = if v.op == Operation::Anomaly {
            "anomaly"
        } else {
            "climatology"
        };
        let [a, b] = frame.layer(v.var).years.unwrap_or(v.baseline);
        title.text.push_str(&format!("  {text} {a}–{b}"));
        if v.smooth {
            title.text.push_str(" smoothed")
        }
    }
    if v.filters.active() {
        title.text.push_str(&format!("   {}", v.filters.label()));
    }
    title
}
// 刻みを送れる座標だけを等幅にする。時系列の軸目盛や平均範囲は動かない。
pub(super) fn moving_digits(fonts: &Fonts, m: &Meta, axis: Axis) -> bool {
    match axis {
        Axis::Time => fonts.output != Output::Still && m.times.len() > 1,
        Axis::Z => fonts.output == Output::Screen && m.z_unit == "hPa" && m.levels.len() > 1,
        _ => false,
    }
}

pub fn heading(
    cr: &Context,
    fonts: &Fonts,
    frame: &Frame,
    fields: &[Meta],
    g: &Geometry,
    u: f64,
) -> Result<(Rect, Rect)> {
    heading_styled(cr, Pen::new(fonts, u, false), frame, fields, g)
}
pub(super) fn heading_styled(
    cr: &Context,
    Pen {
        fonts, u, theme, ..
    }: Pen<'_>,
    frame: &Frame,
    fields: &[Meta],
    g: &Geometry,
) -> Result<(Rect, Rect)> {
    let v = &frame.view;
    let m = &fields[v.var];
    let mut headline = heading_text(frame, fields, name);
    let mut location = location(m, v);
    let mut lev = fixed(m, v, Axis::Z);
    let mut geo_gap = 18.;
    if !lev.is_empty()
        && !matches!(v.analysis, Analysis::Integral { axis: Axis::Z, .. })
        && let Pick::Mean(a, b) = v.pick(Axis::Z)
    {
        // 断面・時系列では同じ単位や平均記号を繰り返さない。
        let start = level(m, a);
        let start = start
            .strip_suffix(&unit(&m.z_unit))
            .unwrap_or(&start)
            .trim_end();
        let grouped = location.starts_with("mean ") || location.contains(", mean ");
        let prefix = if grouped { " " } else { "mean " };
        if grouped {
            location.push(',');
            geo_gap = 0.;
        }
        lev = format!("{prefix}{start}–{}", level(m, b));
    }
    let when = when(m, v);
    let [x, y, w, _] = g.rect;
    let left = if matches!(v.axes[1], Axis::Time | Axis::Z) {
        x
    } else {
        x.min(68. * u)
    };
    let right = (x + w).max(cr.clip_extents()?.2 - 44. * u);
    let measure =
        |title: &Label, s: f64| fonts.width_mixed(cr, &title.text, TITLE * s, &title.italic);
    let tabular = fonts.tabular();
    let changing = |axis| moving_digits(fonts, m, axis) && matches!(v.pick(axis), Pick::Point(_));
    let z_fonts = if changing(Axis::Z) { &tabular } else { fonts };
    let t_fonts = if changing(Axis::Time) {
        &tabular
    } else {
        fonts
    };
    let room = right - left;
    let tw = t_fonts.width(cr, &when, COORD);
    let lw = z_fonts.width(cr, &lev, COORD);
    let location_w = fonts.width(cr, &location, COORD);
    let geo = if location.is_empty() {
        0.
    } else {
        location_w + geo_gap
    };
    // 1000 hPa と 925 hPa を行き来しても、見出しの折り返し位置を変えない。
    let level_space = if !lev.is_empty() && changing(Axis::Z) && v.pick(Axis::Z).first() != 0 {
        lw.max(z_fonts.width(cr, &level(m, 0), COORD))
    } else {
        lw
    };
    let numbers = tw + level_space + geo + 36.;
    let has_coordinates = !location.is_empty() || !lev.is_empty() || !when.is_empty();
    let mut width = measure(&headline, 1.);
    let split = has_coordinates && room < (width + numbers) * 0.9 * u;
    let rest = if split || !has_coordinates {
        0.
    } else {
        numbers
    };
    if (width + rest) * 0.75 * u > room {
        headline = heading_text(frame, fields, super::names::compact);
        width = measure(&headline, 1.);
    }
    let s = ((room - 2. * u) / (width + rest).max(1.))
        .min(u)
        .max(0.66 * u);
    let available = room - rest * s;
    if width * s > available {
        let mut end = 0;
        for (i, _) in headline.text.char_indices() {
            if fonts.width_mixed(cr, &headline.text[..i], TITLE * s, &headline.italic) + TITLE * s
                > available
            {
                break;
            }
            end = i;
        }
        headline.text.truncate(end);
        headline.italic.retain(|r| r.end <= end);
        headline.text.push('…');
        width = measure(&headline, 1.);
    }
    let top = y - if split { 34. * u } else { 24. * u };
    let meta_y = if split { y - 10. * u } else { top };
    let s2 = if split { u.min(room / numbers) } else { s };
    rgb(cr, theme.text);
    fonts.draw_mixed(cr, [left, top], &headline.text, TITLE * s, &headline.italic)?;
    let geo_x = if split {
        left
    } else {
        left + (width + 18.) * s
    };
    fonts.draw(cr, geo_x, meta_y, &location, COORD * s2, 0.)?;
    let lx = geo_x + geo * s2;
    z_fonts.draw(cr, lx, meta_y, &lev, COORD * s2, 0.)?;
    t_fonts.draw(cr, right, meta_y, &when, COORD * s2, 1.)?;
    let box_for = |a: f64, width: f64| {
        if width == 0. {
            [0.; 4]
        } else {
            [a - 5. * u, meta_y - 19. * u, width + 10. * u, 26. * u]
        }
    };
    Ok((box_for(lx, lw * s2), box_for(right - tw * s2, tw * s2)))
}
pub(super) fn ticks(lo: f64, hi: f64, length: f64, step_px: f64, angle: bool) -> Vec<f64> {
    let min = lo.min(hi);
    let max = lo.max(hi);
    let wanted = (max - min) / (length / step_px).floor().max(2.);
    let base = 10_f64.powf(wanted.log10().floor());
    let step = if angle && wanted > 5. {
        [10., 15., 20., 30., 45., 60., 90., 120., 180.]
            .into_iter()
            .find(|&x| x >= wanted)
            .unwrap_or(180.)
    } else {
        [1., 2., 2.5, 5., 10.]
            .into_iter()
            .map(|x| x * base)
            .find(|&x| x >= wanted)
            .unwrap_or(base * 10.)
    };
    let n0 = (min / step - 1e-8).ceil();
    let n1 = (max / step + 1e-8).floor();
    if n0 > n1 {
        return vec![(max + min) * 0.5];
    }
    (0..=(n1 - n0).min(100.) as usize)
        .map(|i| (i as f64 + n0) * step)
        .collect()
}
// 日をまたぐ間引きでは、毎回の目盛が同じ時刻になる間隔を優先する。
fn time_stride(visible: &[Stamp], calendar: Calendar, slots: f64) -> usize {
    let step = (visible.len() as f64 / slots.max(1.)).ceil() as usize;
    if step < 2 {
        return 1;
    }
    let dt = visible[1].seconds(calendar) - visible[0].seconds(calendar);
    if dt <= 0 || 86_400 % dt != 0 {
        return step;
    }
    let per_day = (86_400 / dt) as usize;
    if step * 24 < per_day {
        step
    } else if step >= per_day {
        step.div_ceil(per_day) * per_day
    } else {
        [24, 12, 8, 6, 4, 3, 2, 1]
            .into_iter()
            .filter(|n| per_day.is_multiple_of(*n))
            .map(|n| per_day / n)
            .find(|&n| n >= step)
            .unwrap_or(step)
    }
}

pub fn axes(
    cr: &Context,
    fonts: &Fonts,
    frame: &Frame,
    m: &Meta,
    g: &Geometry,
    u: f64,
) -> Result<()> {
    axes_styled(cr, Pen::new(fonts, u, false), frame, m, g, &[])
}
pub(super) fn axes_styled(
    cr: &Context,
    pen @ Pen {
        fonts, u, theme, ..
    }: Pen<'_>,
    frame: &Frame,
    m: &Meta,
    g: &Geometry,
    value_ticks: &[(f64, String)],
) -> Result<()> {
    let [x, y, w, h] = g.rect;
    let size = TICK * u;
    rgb(cr, theme.axis);
    cr.set_line_width(0.85 * u);
    if g.map
        .as_ref()
        .is_some_and(|m| m.projection != Projection::PlateCarree)
    {
        return Ok(());
    }
    // 投影地図の線は graticule で描く。断面・時系列は間引き後の目盛位置を使う。
    let grid = frame.view.grid;
    let mut lines = Vec::new();
    for d in 0..2 {
        if frame.view.series && d == 1 {
            for (value, text) in value_ticks {
                let py = y + h * (1. - g.scales[1].ratio(*value));
                if grid.enabled {
                    lines.push([[x, py], [x + w, py]]);
                }
                if grid.labels {
                    fonts.draw(cr, x - 11. * u, py + 4.8 * u, text, size, 1.)?;
                }
            }
            continue;
        }
        let a = frame.dims[d].axis;
        let scale = g.scales[d];
        let is_x = d == 0;
        let len = if is_x { w } else { h };
        let space = if is_x {
            if a == Axis::Time { 108. } else { 76. }
        } else {
            if a == Axis::Time { 52. } else { 42. }
        };
        let mut axis_unit = String::new();
        let marks: Vec<(f64, String)> = match a {
            Axis::Time => {
                // 拡大後に残る標本から目盛の間隔を決める。時間反転は描画座標にだけ適用。
                let [lo, hi] = scale.limits();
                let first = m
                    .times
                    .partition_point(|t| (t.seconds(m.calendar) as f64) < lo);
                let end = m
                    .times
                    .partition_point(|t| t.seconds(m.calendar) as f64 <= hi);
                let visible = &m.times[first..end];
                let skip = time_stride(visible, m.calendar, len / (u * space));
                let mut times: Vec<_> = visible.iter().copied().step_by(skip).collect();
                let stamp = |s: f64| Stamp::default().add_seconds(s as i64, m.calendar);
                // 実際の時間境界が見える場合、または標本間を拡大した場合は表示端を補う。
                if !frame.dims[d].bounds.is_empty() || visible.len() < 2 {
                    let start = stamp(lo.ceil())?;
                    let finish = stamp(hi.floor())?;
                    if times.first().is_none_or(|t| start < *t) {
                        times.insert(0, start);
                    }
                    if finish > *times.last().unwrap() {
                        times.push(finish);
                    }
                }
                let different_year = visible.last().is_some_and(|t| times[0].year != t.year)
                    || times[0].year != times.last().unwrap().year;
                let mut calendar = match m.calendar {
                    Calendar::Gregorian => "UTC".into(),
                    c => format!("{c:?}"),
                };
                let first = times[0];
                let same_hour = times.len() > 1
                    && times
                        .iter()
                        .all(|t| t.hour == first.hour && t.minute == 0 && t.second == 0);
                if same_hour && first.hour != 0 {
                    calendar = format!("{:02}:00 {calendar}", first.hour);
                }
                axis_unit = if different_year {
                    calendar
                } else {
                    format!("{}  {calendar}", times[0].year)
                };
                let subday = !same_hour
                    && times
                        .iter()
                        .any(|t| t.hour != 0 || t.minute != 0 || t.second != 0);
                times
                    .into_iter()
                    .map(|t| {
                        let date = if different_year {
                            format!("{}-{:02}-{:02}", t.year, t.month, t.day)
                        } else {
                            format!("{:02}-{:02}", t.month, t.day)
                        };
                        let text = if t.second != 0 {
                            format!("{date}\n{:02}:{:02}:{:02}", t.hour, t.minute, t.second)
                        } else if subday {
                            format!("{date}\n{:02}:{:02}", t.hour, t.minute)
                        } else {
                            date
                        };
                        (t.seconds(m.calendar) as f64, text)
                    })
                    .collect()
            }
            Axis::Z => {
                axis_unit = format!("[{}]", unit(&m.z_unit));
                let [lo, hi] = scale.limits();
                let mut levels: Vec<_> = m
                    .levels
                    .iter()
                    .copied()
                    .filter(|&z| lo <= z && z <= hi)
                    .collect();
                if levels.len() < 2 && m.levels.len() > 1 {
                    levels = ticks(lo, hi, len / u, space, false);
                }
                let skip = (levels.len() as f64 / (len / (space * u)).max(2.)).ceil() as usize;
                levels
                    .into_iter()
                    .step_by(skip.max(1))
                    .map(|z| (z, number(z)))
                    .collect()
            }
            _ => ticks(
                scale.lo,
                scale.hi,
                (len / u).min(if is_x { 768. } else { 336. }),
                space,
                true,
            )
            .into_iter()
            .map(|x| (x, degree(x, a == Axis::Lon)))
            .collect(),
        };
        let mut last = -f64::INFINITY;
        let mut marks = marks
            .into_iter()
            .map(|(v, t)| (scale.ratio(v) * len, t))
            .filter(|(p, _)| (-1e-6..=len + 1e-6).contains(p))
            .collect::<Vec<_>>();
        marks.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (p, label) in marks {
            let parts: Vec<_> = label.lines().collect();
            let width = parts
                .iter()
                .map(|t| fonts.width(cr, t, size))
                .fold(0., f64::max);
            let size = if is_x {
                size
            } else {
                size * ((x - 13. * u) / width).min(1.)
            };
            let r = if is_x {
                width * 0.5
            } else {
                parts.len() as f64 * size * 0.6
            };
            if p - r < last + 6. * u {
                continue;
            }
            last = p + r;
            if grid.enabled && g.map.is_none() && p > 1e-6 && p < len - 1e-6 {
                lines.push(if is_x {
                    [[x + p, y], [x + p, y + h]]
                } else {
                    [[x, y + h - p], [x + w, y + h - p]]
                });
            }
            if !grid.labels {
                continue;
            }
            if is_x {
                let a = x + p;
                let offset = if frame.dims[1].axis == Axis::Time {
                    29.
                } else {
                    21.
                };
                cr.move_to(a, y + h);
                cr.line_to(a, y + h + 4. * u);
                cr.stroke()?;
                for (j, t) in parts.iter().enumerate() {
                    fonts.draw(cr, a, y + h + (offset + j as f64 * 16.) * u, t, size, 0.5)?
                }
            } else {
                let b = y + h - p;
                cr.move_to(x - 4. * u, b);
                cr.line_to(x, b);
                cr.stroke()?;
                for (j, t) in parts.iter().enumerate() {
                    fonts.draw(
                        cr,
                        x - 8. * u,
                        b + (j as f64 * 16. + 5. - (parts.len() - 1) as f64 * 8.) * u,
                        t,
                        size,
                        1.,
                    )?
                }
            }
        }
        if !axis_unit.is_empty() {
            if is_x {
                fonts.draw(cr, x + w, y + h + 55. * u, &axis_unit, size, 1.)?
            } else {
                let available = x - 13. * u;
                let width = fonts.width(cr, &axis_unit, size);
                let size = size * (available / width).min(1.);
                fonts.draw(cr, x - 8. * u, y - 22. * u, &axis_unit, size, 1.)?
            }
        }
    }
    if !lines.is_empty() {
        cr.save()?;
        cr.rectangle(x, y, w, h);
        cr.clip();
        for [[a, b], [c, d]] in lines {
            cr.move_to(a, b);
            cr.line_to(c, d);
        }
        pen.stroke_grid(cr, grid)?;
        cr.restore()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_coordinates_stay_proportional() -> Result<()> {
        let fonts = Fonts::new()?;
        let movie = fonts.for_output(Output::Movie);
        let still = fonts.for_output(Output::Still);
        let mut m = Meta {
            times: vec![Stamp::default()].into(),
            levels: vec![1000.],
            z_unit: "hPa".into(),
            ..Default::default()
        };
        assert!(!moving_digits(&fonts, &m, Axis::Time));
        assert!(!moving_digits(&fonts, &m, Axis::Z));
        let next = m.times[0].add_seconds(21_600, m.calendar)?;
        std::sync::Arc::make_mut(&mut m.times).push(next);
        m.levels.push(850.);
        for output in [&fonts, &movie] {
            assert!(moving_digits(output, &m, Axis::Time));
        }
        assert!(moving_digits(&fonts, &m, Axis::Z));
        assert!(!moving_digits(&movie, &m, Axis::Z));
        assert!(!moving_digits(&still, &m, Axis::Time));
        assert!(!moving_digits(&still, &m, Axis::Z));
        Ok(())
    }

    #[test]
    fn climate_heading_omits_only_the_year_of_an_instant() -> Result<()> {
        let mut m = Meta {
            times: vec![Stamp::default()].into(),
            ..Default::default()
        };
        let next = m.times[0].add_seconds(21_600, m.calendar)?;
        std::sync::Arc::make_mut(&mut m.times).push(next);
        let v = View {
            t: 1,
            op: Operation::Climate,
            ..Default::default()
        };
        assert_eq!(when(&m, &v), "01-01 06:00 UTC");

        let anomaly = View {
            op: Operation::Anomaly,
            ..v
        };
        assert_eq!(when(&m, &anomaly), "1970-01-01 06:00 UTC");
        Ok(())
    }

    #[test]
    fn daily_averages_and_six_hourly_observations_have_distinct_labels() -> Result<()> {
        let view = View::default();
        let climate = View {
            op: Operation::Climate,
            ..View::default()
        };
        let daily = crate::nc::open(std::path::Path::new("tests/data/temp_day.nc"))?;
        let m = &daily[0].meta;
        assert_eq!(when(m, &view), "2022-12-31");
        assert_eq!(when(m, &climate), "12-31");
        let inst = crate::nc::open(std::path::Path::new("tests/data/temp_6h.nc"))?;
        assert_eq!(when(&inst[0].meta, &view), "2022-12-31 00:00 UTC");
        assert_eq!(when(&inst[0].meta, &climate), "12-31 00:00 UTC");
        let rain = crate::nc::open(std::path::Path::new("tests/data/rain_30m.nc"))?;
        assert_eq!(when(&rain[0].meta, &view), "2024-06-01 00:00–00:30 UTC");
        Ok(())
    }

    #[test]
    fn subdaily_ticks_return_to_the_same_hour_on_long_axes() -> Result<()> {
        let cal = Calendar::Gregorian;
        let times: Vec<_> = (0..100)
            .map(|i| Stamp::default().add_seconds(i * 21_600, cal))
            .collect::<Result<_>>()?;
        assert_eq!(time_stride(&times, cal, 9.5), 12);
        assert_eq!(time_stride(&times[..4], cal, 4.), 1);
        assert_eq!(time_stride(&times[..1], cal, 2.), 1);
        Ok(())
    }

    #[test]
    fn integral_uses_requested_bounds_and_result_units() {
        let q = Meta {
            name: "q".into(),
            standard_name: "specific_humidity".into(),
            units: "kg/kg".into(),
            levels: vec![1000., 850., 500., 300.],
            z_unit: "hPa".into(),
            ..Default::default()
        };
        let mut frame = Frame::default();
        let v = &mut frame.view;
        v.analysis = Analysis::Integral {
            axis: Axis::Z,
            bounds: [955., 325.],
        };
        v.picks[Axis::Z as usize] = Some(Pick::Mean(0, 3));
        v.mode = crate::view::Mode::Lines;
        assert_eq!(fixed(&q, v, Axis::Z), "955–325 hPa");
        let label = heading_text(&frame, &[q], name);
        assert_eq!(
            label.text,
            "Vertical integral of specific humidity (q) [kg m⁻²]"
        );
        assert_eq!(&label.text[label.italic[0].clone()], "q");
        let mut v = frame.view;
        v.analysis = Analysis::Integral {
            axis: Axis::Time,
            bounds: [0., 1800.],
        };
        let rain = Meta {
            times: vec![Stamp::default()].into(),
            ..Default::default()
        };
        assert_eq!(when(&rain, &v), "1970-01-01 00:00–00:30 UTC");
    }

    #[test]
    fn vorticity_names_both_components_instead_of_the_primary_wind() {
        let fields = ["u", "v"].map(|name| Meta {
            name: name.into(),
            units: "m/s".into(),
            ..Default::default()
        });
        let mut frame = Frame::default();
        frame.view.analysis = Analysis::Curl(1);
        frame.view.series = true;
        let label = heading_text(&frame, &fields, name);
        assert_eq!(label.text, "Vertical vorticity (u, v) [s⁻¹]");
        let vars: Vec<_> = label
            .italic
            .iter()
            .map(|r| &label.text[r.clone()])
            .collect();
        assert_eq!(vars, ["u", "v"]);
    }

    #[test]
    fn converted_geopotential_title_names_the_height_target() {
        let meta = Meta {
            name: "z".into(),
            standard_name: "geopotential".into(),
            units: "m2 s-2".into(),
            ..Default::default()
        };
        let frame = Frame {
            view: View {
                transform: crate::units::Transform {
                    unit: Some("m".into()),
                    ..Default::default()
                },
                ..Default::default()
            },
            layers: vec![crate::view::Layer {
                var: 0,
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(title(&frame, &[meta]), "Geopotential height (z) [m]");
        let gh = Meta {
            name: "gh".into(),
            standard_name: "geopotential_height".into(),
            units: "m".into(),
            ..Default::default()
        };
        let mut back = frame;
        back.view.transform.unit = Some("m²/s²".into());
        assert_eq!(title(&back, &[gh]), "Geopotential (gh) [m² s⁻²]");
    }
}
