//! 処理中の変数と、今回の要求に対する進捗を両方の画面に表示する。
use super::*;
use crate::view::{Operation as Quantity, Pick};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Progress {
    Reading(usize, usize),
    Transferring,
    Drawing,
}

impl App {
    pub(super) fn show_progress(&mut self, progress: Progress) {
        self.progress = Some(progress);
        self.queued_feedback = Some(self.queued.len());
        let c = &self.c;
        let v = &c.view;
        let en = c.english();
        let (title, step, count) = match progress {
            Progress::Reading(done, count) => {
                let title = if self.writing.is_some() {
                    tr(en, "保存中", "Saving")
                } else if self.task == Some(extra::Task::Stats) {
                    tr(en, "統計を計算中", "Computing statistics")
                } else {
                    c.reading_label(count)
                };
                (title, done.saturating_add(1), count)
            }
            // 転送・描画には読取件数の分母を流用しない。
            Progress::Transferring => (tr(en, "データを転送中", "Transferring data"), 0, 0),
            Progress::Drawing => (tr(en, "描画中", "Rendering"), 0, 0),
        };
        let mut fields = crate::render::names::Label::default();
        for i in v.layers() {
            if !fields.text.is_empty() {
                fields.text.push_str(", ");
            }
            fields.variable(&c.info.fields[i].name);
        }
        let mut context = String::new();
        if self.writing.is_none() && self.task.is_none() {
            let m = c.m();
            if !v.varies(Axis::Z)
                && matches!(v.pick(Axis::Z), Pick::Point(_))
                && v.z < m.levels.len()
            {
                context.push_str(&format!("  {}", crate::render::labels::level(m, v.z)));
            }
            if !v.varies(Axis::Time)
                && v.op != Quantity::Climate
                && matches!(v.pick(Axis::Time), Pick::Point(_))
                && let Some(stamp) = m.times.get(v.t)
            {
                context.push_str(&format!("  {stamp}"));
            }
        }
        let mut suffix = String::new();
        if count > 1
            && v.varies(Axis::Z)
            && !v.varies(Axis::Time)
            && count == c.m().nz()
            && self.task.is_none()
            && self.writing.is_none()
            && v.op == Quantity::Raw
            && !v.filters.active()
        {
            suffix.push_str(if en { " levels" } else { " 層" });
        }
        let n = self.queued.iter().take_while(|(key, _)| arrow(key)).count();
        if n > 0 {
            suffix.push_str(&tr(
                en,
                &format!("  待ち {n} コマ"),
                &format!("  {n} queued"),
            ));
        }
        self.c.notice = self.screen.set_status(overlay::Status::Progress {
            title,
            fields,
            context,
            step,
            count,
            suffix,
            cancel: tr(en, " で中止", " to cancel"),
        });
    }
}

impl Control {
    fn reading_label(&self, count: usize) -> String {
        let v = &self.view;
        let en = self.english();
        if v.op == Quantity::Climate {
            tr(en, "気候値を計算中", "Computing climatology")
        } else if v.op == Quantity::Anomaly {
            tr(en, "偏差を計算中", "Computing anomaly")
        } else if v.filters.active() {
            tr(en, "フィルター処理中", "Filtering")
        } else if count > v.plane_count(self.m()) {
            tr(en, "表示範囲を計算中", "Computing display range")
        } else if v.series {
            tr(en, "時系列を読み込み中", "Reading time series")
        } else if v.map() {
            tr(en, "読み込み中", "Loading")
        } else {
            let [x, y] = v.axes.map(Axis::name);
            format!(
                "{x} × {y}  {}",
                tr(en, "断面を読み込み中", "Reading section")
            )
        }
    }
}
