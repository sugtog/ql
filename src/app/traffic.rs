//! 公開ストアで長期間の処理を選んだとき、最初の要求を送る前に規模を示す。
use super::*;
use crate::view::Operation as Mode;

const ASK_ABOVE: usize = 240;

fn span([a, b]: [usize; 2]) -> usize {
    a.abs_diff(b) + 1
}

fn filtered_reads(v: &View, nt: usize, available: usize) -> usize {
    match &v.filters.time {
        None => nt,
        Some(_) if v.filter_after_slice() => nt,
        // 窓の重なりを保存しきれないと同じ面を複数回読む。上限で見積もる。
        Some(f) => nt.saturating_mul(
            (1 + 2 * crate::filter::time::hourly_radius(f).min(available)).min(available),
        ),
    }
}

// 読み込み側が全入力面を保持できた直後なら、時刻の差分だけで足りる。
// 複数枚の保存や軸・層の変更は、改めて通常の見積もりを使う。
pub(super) fn reuses_window(now: &View, previous: &View) -> bool {
    let mut moved = previous.clone();
    moved.t = now.t;
    moved == *now
        && previous
            .t
            .abs_diff(now.t)
            .saturating_mul(now.layers().len())
            <= ASK_ABOVE
}

impl Control {
    // 1面 = 1変数・1時刻・1層。圧縮量とキャッシュの内容は開くまで不明。
    fn cloud_planes(&self, action: &Effect) -> usize {
        if !self.cloud() || !self.chosen {
            return 0;
        }
        let v = &self.view;
        let m = self.m();
        let n = v.layers().len() + usize::from(v.analysis.partner().is_some());
        // 公開 ERA5 は元の1時間面の枚数で通信量を見積もる。
        let planes_per_bin = if let Some(spec) = v.resample {
            match spec.interval {
                crate::resample::Interval::Seconds(n) => (n as usize).div_ceil(3600),
                crate::resample::Interval::Months(n) => n as usize * 31 * 24,
            }
        } else {
            1
        };
        if matches!(action, Effect::Prepare) {
            return m
                .nt()
                .saturating_mul(planes_per_bin)
                .saturating_mul(m.nz())
                .saturating_mul(n);
        }
        let samples = |a| span([v.pick(a).first(), v.pick(a).last()]);
        let scan = (v.exact_range || v.all_levels)
            && !(matches!(action, Effect::Draw)
                && self.shown.as_ref().is_some_and(|f| {
                    crate::engine::stats_key(&f.view) == crate::engine::stats_key(v)
                }));
        let mut nt = if v.varies(Axis::Time) || scan {
            m.nt()
        } else {
            samples(Axis::Time)
        };
        let mut nz = if v.varies(Axis::Z) || scan && v.all_levels {
            m.nz()
        } else {
            samples(Axis::Z)
        };
        match action {
            Effect::Write(s) => {
                if s.format.movie() {
                    nt = nt.max(span([s.playback.start, s.playback.end]));
                }
                if let Some(b) = s.batch {
                    if let Some(t) = b.time {
                        nt = nt.max(span(t));
                    }
                    if let Some(z) = b.level {
                        nz = nz.max(span(z));
                    }
                }
            }
            Effect::Play if v.filters.time.is_some() => {
                nt = nt.max(span([self.playback.start, self.playback.end]));
            }
            Effect::Draw | Effect::Refresh | Effect::Restore(_) => {}
            _ => return 0,
        }
        match v.analysis {
            crate::analysis::Analysis::Gradient(Axis::Time) => {
                nt = nt.saturating_add(2).min(m.nt())
            }
            crate::analysis::Analysis::Gradient(Axis::Z) => nz = nz.saturating_add(2).min(m.nz()),
            _ => {}
        }
        nt = filtered_reads(v, nt, m.nt());
        if v.op != Mode::Raw {
            let years = v.baseline[1].abs_diff(v.baseline[0]) as usize + 1;
            let count = if v.smooth { 121 } else { 1 };
            nt = nt.saturating_mul(years * count + usize::from(v.op == Mode::Anomaly));
            if v.filters.time.is_none() {
                nt = nt.min(self.original.fields[v.var].nt());
            }
        }
        n.saturating_mul(nt)
            .saturating_mul(nz)
            .saturating_mul(planes_per_bin)
    }

    pub(super) fn read_dialog(&self, count: usize) -> panel::Panel {
        let en = self.english();
        // ARCO の完全な気圧面に換算する。圧縮、既存キャッシュ、部分読みのため
        // 実際の通信量・同時に必要なメモリとは区別する。
        let gib = count as f64 * crate::cloud::PLANE_BYTES as f64 / 1024_f64.powi(3);
        let size = if gib >= 1024. {
            format!("{:.1} TiB", gib / 1024.)
        } else {
            format!("{gib:.1} GiB")
        };
        let mut planes = count.to_string();
        for i in (1..planes.len()).rev().skip(2).step_by(3) {
            planes.insert(i, ',');
        }
        let mut panel = panel::Panel::list(
            Menu::ConfirmRead(count),
            &tr(en, "ERA5 の読み込み", "Read ERA5 data"),
            vec![
                (tr(en, "戻る", "Back"), Operation::Back),
                (
                    tr(
                        en,
                        &format!("約 {planes} 面を読み込む"),
                        &format!("Read ~{planes} planes"),
                    ),
                    Operation::ConfirmRead,
                ),
            ],
        );
        panel.hint = if self.view.filters.time.is_some() && !self.view.filter_after_slice() {
            tr(
                en,
                &format!("再読み込みを含め最大 {size} 相当　period で短縮"),
                &format!("Up to {size} incl. rereads. Shorten with period."),
            )
        } else {
            tr(
                en,
                &format!("展開後 {size} 相当　period で期間を短縮できます"),
                &format!("{size} uncompressed. Use period for a shorter interval."),
            )
        };
        panel
    }
}

#[cfg(test)]
#[test]
fn hourly_traffic_counts_repeated_reads_but_not_a_single_time_section() {
    let mut v = View::default();
    v.filters.time = Some(crate::filter::TimeFilter {
        method: crate::filter::Method::Lanczos,
        pass: crate::filter::Pass::Lowpass,
        cutoff: 86_400.,
        second: None,
        unit: crate::filter::TimeUnit::Day,
    });
    assert_eq!(filtered_reads(&v, 50, 50), 2500);
    assert_eq!(filtered_reads(&v, 1, 50), 50);
    v.axes = [Axis::Lon, Axis::Time];
    assert_eq!(filtered_reads(&v, 50, 50), 50);
}

impl App {
    pub(super) fn confirm_transfer(&mut self, action: Effect) -> Option<Effect> {
        if let Effect::ConfirmRead(ok) = action {
            let request = self.deferred.take()?;
            if ok {
                return Some(request);
            }
            if !matches!(request, Effect::Prepare | Effect::Write(_) | Effect::Play) {
                self.failed(tr(
                    self.c.english(),
                    "読み込みを取り消しました",
                    "Read cancelled",
                ));
            }
            return None;
        }
        if !matches!(
            action,
            Effect::Draw
                | Effect::Refresh
                | Effect::Restore(_)
                | Effect::Write(_)
                | Effect::Prepare
                | Effect::Play
        ) {
            return Some(action);
        }
        // 表示用の格子や色番号が手元にあるなら、履歴の復元に再走査は不要。
        if self.c.cloud()
            && (matches!(action, Effect::Draw) && self.cache.can_draw(&self.c.view, &self.c.info)
                || matches!(&action, Effect::Write(s) if !self.c.remote_save && s.batch.is_none() && !s.format.movie()
                && self.c.shown.as_ref().is_some_and(|f| f.view == self.c.view && f.display.is_none())))
        {
            return Some(action);
        }
        let n = self.c.cloud_planes(&action);
        if n > ASK_ABOVE {
            if matches!(action, Effect::Draw)
                && self
                    .retained
                    .as_ref()
                    .is_some_and(|(id, prev)| self.id == *id && reuses_window(&self.c.view, prev))
            {
                return Some(action);
            }
            self.held = None;
            self.deferred = Some(action);
            self.c.open(Menu::ConfirmRead(n));
            None
        } else {
            Some(action)
        }
    }
}

#[cfg(test)]
#[test]
fn retained_input_reduces_only_small_time_steps_on_the_same_map() {
    let mut prev = View {
        wind: Some([1, 2]),
        t: 999,
        ..Default::default()
    };
    prev.filters.time = Some(crate::filter::TimeFilter {
        method: crate::filter::Method::Lanczos,
        pass: crate::filter::Pass::Lowpass,
        cutoff: 86_400.,
        second: None,
        unit: crate::filter::TimeUnit::Day,
    });
    let mut v = prev.clone();
    v.t -= 1;
    assert!(reuses_window(&v, &prev));
    v.t = prev.t + 81;
    assert!(!reuses_window(&v, &prev));
    v.t = prev.t + 1;
    v.z += 1;
    assert!(!reuses_window(&v, &prev));
    v.z = prev.z;
    v.filters.time = None;
    assert!(!reuses_window(&v, &prev));
}
