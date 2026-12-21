//! 短いコマンドを、同じ画面の選択項目または入力欄の値に変換する。
use super::{Axis, Control, Effect, Menu, Operation, commands, tr};
use anyhow::{Context, Result, bail, ensure};

impl Control {
    pub(super) fn options_command(&mut self, name: &str, rest: &str) -> Result<Effect> {
        let en = self.english();
        let Some(Operation::Open(mut id)) = self.menu_command(name) else {
            bail!(
                "{}",
                tr(en, "この図では使えません", "Unavailable for this view")
            );
        };
        let args: Vec<_> = rest.split_whitespace().collect();
        match id {
            Menu::Sections => return self.direct_axes(&args),
            Menu::Range | Menu::Scale => {
                ensure!(
                    args.len() == 3
                        && args
                            .iter()
                            .all(|s| s.parse::<f64>().is_ok_and(f64::is_finite))
                        && (id == Menu::Scale || self.menu_command("scale").is_some()),
                    "{name} 0 5 1"
                );
                id = Menu::Scale;
            }
            _ => {}
        }

        let count = self.menu(id).values().len();
        let values: Vec<String> = match (id, args.as_slice()) {
            (Menu::Region, [w, e, s, n]) => vec![format!("{w} {e}"), format!("{s} {n}")],
            (Menu::Region, [lon, lat])
                if commands::endpoints(Axis::Lon, lon)?.is_some()
                    && commands::endpoints(Axis::Lat, lat)?.is_some() =>
            {
                vec![lon.to_string(), lat.to_string()]
            }
            (Menu::Region, _) => bail!("region 60 150 10S 30N"),
            (Menu::ProjectionOptions, ["auto"]) => vec![String::new(); count],
            (Menu::Period, _) => {
                let (a, b) = commands::endpoints(Axis::Time, rest)?.context("period #1 #8")?;
                vec![a.to_owned(), b.to_owned()]
            }
            (Menu::Zoom, _) if count == 1 => vec![rest.to_owned()],
            (Menu::Zoom, [other, time @ ..])
                if self.view.axes[1] == Axis::Time && !time.is_empty() =>
            {
                vec![other.to_string(), time.join(" ")]
            }
            (Menu::Zoom, [time @ .., other])
                if self.view.axes[0] == Axis::Time && !time.is_empty() =>
            {
                vec![time.join(" "), other.to_string()]
            }
            (Menu::Playback, [start, rest @ ..]) => {
                // +4 や +1d は再生の長さとして従来どおり後段に渡す。
                if let Some((a, b)) = commands::endpoints(Axis::Time, start)? {
                    vec![a.into(), b.into(), rest.join(" ")]
                } else {
                    let (end, speed) = rest.split_first().context("playback #1 #8")?;
                    vec![start.to_string(), end.to_string(), speed.join(" ")]
                }
            }
            _ => args.into_iter().map(str::to_owned).collect(),
        };
        ensure!(
            values.len() == count,
            "{}",
            tr(
                en,
                &format!("{name} の入力は {count} 項目です。{name} だけで入力欄を開けます"),
                &format!("Expected {count} fields. Run {name} alone to open the form."),
            )
        );
        self.apply_values(id, &values)
    }

    fn direct_axes(&mut self, args: &[&str]) -> Result<Effect> {
        let [x, y, fixed @ ..] = args else {
            bail!("axes lon time");
        };
        let axis = |s: &str| {
            let name = if matches!(s, "z" | "plev") { "lev" } else { s };
            Axis::ALL
                .into_iter()
                .find(|a| a.name() == name)
                .context("axes  lon / lat / time / lev")
        };
        let pair = [axis(x)?, axis(y)?];
        let id = Menu::Fixed(pair);
        // メニューは各組を1回だけ示す。直接指定では横軸と縦軸を逆順でも受け付ける。
        let sections = self.menu(Menu::Sections);
        ensure!(
            [pair, [pair[1], pair[0]]]
                .into_iter()
                .any(|axes| sections.contains(&Operation::Open(Menu::Fixed(axes)))),
            "{}",
            tr(
                self.english(),
                "axes で選べる軸の組み合わせを確認してください",
                "Use axes to check available axis pairs."
            )
        );
        // 指定のない軸には、照会した点や直前の平均範囲を含む既定値を残す。
        let mut values = self.menu(id).values();
        // 日時の空白は、別の軸との間の区切りではない。
        let mut tokens = fixed.iter().copied().peekable();
        for (value, axis) in values.iter_mut().zip(super::section::fixed(self.m(), pair)) {
            let Some(token) = tokens.next() else { break };
            let mut text = token.to_owned();
            if axis == Axis::Time {
                while let Some(clock) = tokens.next_if(|s| {
                    s.split_once(':').is_some_and(|(h, mm)| {
                        (1..=2).contains(&h.len())
                            && h.bytes().all(|c| c.is_ascii_digit())
                            && mm.starts_with(|c: char| c.is_ascii_digit())
                    })
                }) {
                    text.push(' ');
                    text.push_str(clock);
                }
            }
            *value = text;
        }
        ensure!(
            tokens.next().is_none(),
            "{}",
            tr(
                self.english(),
                "固定する軸の指定が多すぎます",
                "Too many fixed coordinates."
            )
        );
        self.apply_values(id, &values)
    }
}

#[cfg(test)]
#[test]
fn section_and_time_accept_the_same_range_separators() -> Result<()> {
    use crate::{
        config::Config,
        editor::{History, Key},
        engine::Engine,
        view::Pick,
    };
    let e = Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?;
    let mut c = Control::new(e.info.into(), Config::default(), History::default());
    for sep in ["..", ":", "~"] {
        let time = format!("time #1{sep}#4");
        c.submit_line(&time)?;
        assert_eq!(c.m().nt(), 4);
        c.submit_line("time all")?;
        c.key(Key::Paste(format!("axes lon time 10S{sep}10N 850")), 1)?;
        c.key(Key::Enter, 1)?;
        assert_eq!(c.view.pick(Axis::Lat), Pick::Mean(14, 17));
        assert_eq!(c.m().levels[c.view.z], 850.);
        c.key(Key::Paste(time), 0)?;
        c.key(Key::Enter, 0)?;
        assert_eq!(commands::axis_window(&c.view, c.m(), Axis::Time), 0..4);
        assert_eq!(c.m().nt(), 8);
        c.submit_line("axes map")?;
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn short_dates_use_available_records_and_inclusive_endpoints() -> Result<()> {
    use crate::{config::Config, editor::History, engine::Engine};
    let e = Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?;
    let mut c = Control::new(e.info.into(), Config::default(), History::default());
    c.submit_line("time 2023-01")?;
    assert_eq!(c.view.t, 4);
    c.submit_line("time 2022")?;
    assert_eq!(c.view.t, 0);
    c.submit_line("playback 2022-12 2022")?;
    assert_eq!((c.playback.start, c.playback.end), (0, 3));
    c.submit_line("time 2022 2022")?;
    assert_eq!(c.m().nt(), 4);
    c.submit_line("time all")?;
    c.submit_line("axes lon time northernmost top")?;
    c.submit_line("time 2023:2023-01")?;
    assert_eq!(commands::axis_window(&c.view, c.m(), Axis::Time), 4..8);
    Ok(())
}

#[cfg(test)]
#[test]
fn named_and_open_coordinates_reach_the_same_forms() -> Result<()> {
    use crate::{config::Config, editor::History, engine::Engine, view::Pick};
    let e = Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?;
    let mut c = Control::new(e.info.into(), Config::default(), History::default());
    c.submit_line("playback #-3: 5fps")?;
    assert_eq!(
        (c.playback.start, c.playback.end, c.playback.fps),
        (5, 7, 5.)
    );
    c.submit_line("period earliest~latest")?;
    assert_eq!(c.m().nt(), 8);
    c.submit_line("axes lon plev northernmost 2022-12-31 12:00Z")?;
    assert_eq!(c.view.t, 2);
    assert_eq!(c.view.pick(Axis::Lat), Pick::Point(c.m().ny() - 1));
    c.submit_line("axes lon time southernmost top")?;
    assert_eq!(c.view.z, c.m().nz() - 1);
    c.submit_line("zoom : 2022-12-31 12:00Z~2023-01-01 06:00Z")?;
    assert_eq!(commands::axis_window(&c.view, c.m(), Axis::Time), 2..6);
    c.submit_line("zoom all :")?;
    assert_eq!(commands::axis_window(&c.view, c.m(), Axis::Time), 0..8);
    Ok(())
}
