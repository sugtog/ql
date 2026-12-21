//! 実行したコマンドを残し、その下の標準出力だけをスクロールする。
use super::*;
use unicode_width::UnicodeWidthChar;

// 最大化中などは窓の下端を伸ばせない。入力用に確保済みの余白に寄せて目盛を残す。
pub(super) struct Layout {
    rows: usize,
    step: f64,
    pub(super) baseline: f64,
}
impl Layout {
    pub fn new(size: Size) -> Self {
        if size.bottom > 0 {
            Self {
                rows: 3,
                step: 17.,
                baseline: 18.,
            }
        } else {
            Self {
                rows: 5,
                step: 20.,
                baseline: 25.,
            }
        }
    }
    pub fn height(&self, total: usize) -> f64 {
        if total == 0 {
            return 40.;
        }
        self.baseline * 2. - 10. + total.min(self.rows) as f64 * self.step
    }
}
const FONT: f64 = 14.;

#[derive(Default)]
pub(crate) struct Console {
    command: String,
    output: String,
    error: bool,
    columns: usize,
    lines: Vec<String>,
    top: usize,
    wheel: f64,
    rows: usize,
}

impl Console {
    pub fn new(command: &str) -> Self {
        Self {
            command: format!("!{command}"),
            ..Self::default()
        }
    }

    pub fn finish(&mut self, result: Result<String, String>) {
        self.error = result.is_err();
        self.output = result.unwrap_or_else(|err| err);
        self.columns = 0;
    }

    fn wrap(&mut self, columns: usize) {
        self.columns = columns;
        self.lines.clear();
        for line in self.output.lines() {
            let (mut start, mut width) = (0, 0);
            for (i, c) in line.char_indices() {
                let w = c.width().unwrap_or(0);
                if width + w > columns && i > start {
                    self.lines.push(line[start..i].to_owned());
                    start = i;
                    width = 0;
                }
                width += w;
            }
            self.lines.push(line[start..].to_owned());
        }
    }

    pub fn scroll(&mut self, n: isize) {
        self.top = self
            .top
            .saturating_add_signed(n)
            .min(self.lines.len().saturating_sub(self.rows));
    }
    pub fn page(&mut self, direction: isize) {
        self.scroll(direction * self.rows as isize);
    }
    pub fn wheel(&mut self, delta: f64) {
        self.wheel -= delta;
        self.scroll(self.wheel.trunc() as isize);
        self.wheel = self.wheel.fract();
    }

    pub fn prompt(&mut self, size: Size) -> Prompt {
        // 同梱 JetBrains Mono の1桁は 0.6 em。窓幅の変更時だけ行を折り返す。
        let columns = ((f64::from(size.width) / size.scale - 44.) / (FONT * 0.6)).max(1.) as usize;
        if self.columns != columns {
            self.wrap(columns);
        }
        self.rows = Layout::new(size).rows;
        let count = self.lines.len();
        self.top = self.top.min(count.saturating_sub(self.rows));
        Prompt {
            line: self.command.clone(),
            page: Some((self.top, count)),
            shell_output: Some(self.lines[self.top..(self.top + self.rows).min(count)].join("\n")),
            error: self.error,
            ..Default::default()
        }
    }
}

impl Paint<'_> {
    pub(super) fn console(
        &self,
        [x, y]: [f64; 2],
        p: &Prompt,
        output: &str,
        (top, total): (usize, usize),
        layout: Layout,
    ) -> Result<()> {
        let Layout {
            rows,
            step,
            baseline,
        } = layout;
        self.label(
            [x, y + baseline, self.width - x - 19.],
            &p.line,
            16.,
            self.theme.text,
        )?;
        let ink = if p.error {
            self.theme.error
        } else {
            self.theme.text
        };
        for (i, text) in output.split('\n').enumerate() {
            self.label(
                [19., y + baseline + step * (i + 1) as f64, self.width - 38.],
                text,
                FONT,
                ink,
            )?;
        }
        if total > rows {
            let track = step * rows as f64;
            let thumb = (track * rows as f64 / total as f64).max(10.);
            let offset = (track - thumb) * top as f64 / (total - rows) as f64;
            rgb(self.cr, self.theme.border);
            self.rounded(
                [
                    self.width - 10.,
                    y + baseline + step - 12. + offset,
                    4.,
                    thumb,
                ],
                2.,
            );
            self.cr.fill()?;
        }
        Ok(())
    }
}
