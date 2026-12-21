//! 集計方法ごとによく使う間隔を並べ、任意の間隔も同じ単位で入力する。
use super::{Control, Menu, Operation, panel::Panel, tr};
use crate::{
    color::{self, Kind},
    resample::{Interval, Method, Resample, native_step},
};
use anyhow::{Result, bail};

pub(super) fn parse(args: &str) -> Result<Resample> {
    let mut words = args.split_whitespace();
    let (Some(interval), Some(method), None) = (words.next(), words.next(), words.next()) else {
        bail!("resample 1d mean / resample 6h sum / resample off");
    };
    Ok(Resample {
        interval: interval.parse()?,
        method: method.parse()?,
    })
}

fn method_label(en: bool, method: Method) -> String {
    match method {
        Method::Mean => tr(en, "平均", "Mean"),
        Method::Sum => tr(en, "合計", "Sum"),
    }
}

impl Control {
    pub(super) fn can_resample(&self) -> bool {
        self.view.resample.is_some()
            || self
                .info
                .fields
                .get(self.view.var)
                .is_some_and(|m| m.nt() > 1)
    }

    pub(super) fn resample_menu(&self) -> Panel {
        use Operation::{Open, SetResample};
        let en = self.english();
        let mut p = Panel::list(
            Menu::Resample,
            &tr(en, "リサンプリング", "Resample time"),
            vec![],
        );
        // 再設定時にも、集計前の時間軸に合う候補を選べるようにする。
        let original = &self.original.fields[self.view.var];
        for method in [Method::Mean, Method::Sum] {
            if method == Method::Sum && color::classify(original) == Kind::Direction {
                continue;
            }
            let label = method_label(en, method);
            for (interval, ja, english) in [
                (Interval::Seconds(3600), "1時間", "1 hour"),
                (Interval::Seconds(21600), "6時間", "6 hours"),
                (Interval::Seconds(86400), "1日", "1 day"),
                (Interval::Months(1), "1か月", "1 month"),
                (Interval::Months(12), "1年", "1 year"),
            ] {
                if interval.available(original) {
                    p.add(
                        &label,
                        tr(en, ja, english),
                        "",
                        SetResample(Some(Resample { interval, method })),
                    );
                }
            }
            p.add(
                &label,
                tr(en, "間隔を指定…", "Custom interval…"),
                "",
                Open(Menu::ResampleInterval(method)),
            );
        }
        if let Some(current) = self.view.resample {
            p.add(
                "",
                tr(en, "リサンプリングを解除", "Clear resampling"),
                "",
                SetResample(None),
            );
            let active = SetResample(Some(current));
            p.hint = format!(
                "{}  ·  {}",
                method_label(en, current.method),
                current.interval
            );
            let selected = if p.contains(&active) {
                active
            } else {
                Open(Menu::ResampleInterval(current.method))
            };
            p = p.select_op(selected);
        }
        p
    }

    pub(super) fn resample_form(&self, method: Method) -> Panel {
        let en = self.english();
        let interval = self
            .view
            .resample
            .map(|r| r.interval.to_string())
            .unwrap_or_else(|| {
                let step = native_step(&self.original.fields[self.view.var]).unwrap_or(0);
                if step < 86400 {
                    "1d"
                } else if step < 28 * 86400 {
                    "1mo"
                } else {
                    "1y"
                }
                .into()
            });
        Panel::form(
            Menu::ResampleInterval(method),
            &method_label(en, method),
            &tr(
                en,
                "時間の単位を付けて入力　例  30min、6h、1d、1mo、1y",
                "Include the unit, e.g. 30min, 6h, 1d, 1mo, 1y",
            ),
            vec![(&tr(en, "間隔", "Interval"), interval)],
        )
    }
}
