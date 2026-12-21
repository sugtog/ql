use super::Line;
use crate::{app::shortcuts, model::Meta, time::Stamp, view::Axis};
use std::ops::Range;

#[derive(Debug, Clone)]
enum Matches {
    Labels(Vec<String>),
    // 長期の30分値でも、全時刻を補完用の文字列に変換しない。
    Indices {
        base: usize,
        from_end: bool,
        spans: Vec<Range<usize>>,
    },
    Dates(Range<usize>, bool),
}

fn date(t: &Stamp, compact: bool) -> String {
    if compact {
        // 範囲の各端点は空白のない1語として渡す。
        t.to_string().replace(' ', "-").replace(':', "")
    } else {
        t.to_string()
    }
}

fn commands(prefix: &str) -> Matches {
    // 新しいコマンドと先頭が重なっても従来の短縮入力は保つ。
    let prefix = prefix.to_ascii_lowercase();
    let preferred = match prefix.as_str() {
        "t" => "time",
        "le" => "lev",
        "lo" => "lon",
        "la" => "lat",
        "con" => "contour",
        _ => &prefix,
    };
    let mut names = shortcuts::menu_commands();
    let exact = names.iter().any(|s| s == preferred);
    names.retain(|s| {
        if exact {
            s == preferred
        } else {
            s.starts_with(preferred)
        }
    });
    names.sort_by_key(|s| match s.as_str() {
        "lat" => 0,
        "lev" => 1,
        "lon" => 2,
        "plev" => 4,
        _ => 3,
    });
    for name in &mut names {
        if matches!(
            name.as_str(),
            "lon"
                | "lat"
                | "lev"
                | "time"
                | "math"
                | "unit"
                | "vector"
                | "vars"
                | "main"
                | "overlay"
                | "wind"
                | "convergence"
                | "divergence"
                | "curl"
                | "scale"
                | "baseline"
        ) || super::accepts_ranges(name)
            || super::accepts_path(name)
            || !shortcuts::arguments(name).is_empty()
        {
            name.push(' ');
        }
    }
    Matches::Labels(names)
}

fn labels(items: impl IntoIterator<Item = impl AsRef<str>>, prefix: &str) -> Matches {
    let prefix = prefix.to_ascii_lowercase().replace('²', "2");
    Matches::Labels(
        items
            .into_iter()
            .filter_map(|item| {
                let label = item.as_ref();
                let lower = label.to_ascii_lowercase().replace('²', "2");
                (lower.starts_with(&prefix) || lower.trim_start_matches('°').starts_with(&prefix))
                    .then(|| label.to_owned())
            })
            .collect(),
    )
}

fn filter_completion(args: &[&str], token: &str) -> Option<Matches> {
    let choices: Vec<String> = match args {
        [] => ["time ", "space ", "lon ", "lat ", "off "]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        ["off"] => ["time ", "space ", "lon ", "lat "]
            .into_iter()
            .map(str::to_owned)
            .collect(),
        [domain] if matches!(*domain, "time" | "space" | "lon" | "lat") => {
            vec!["lanczos ".into(), "butterworth ".into()]
        }
        [domain, method]
            if matches!(*domain, "time" | "space" | "lon" | "lat")
                && matches!(*method, "lanczos" | "butterworth") =>
        {
            vec!["lowpass ".into(), "highpass ".into(), "bandpass ".into()]
        }
        [domain, _, pass]
            if matches!(*domain, "time" | "space" | "lon" | "lat")
                && matches!(*pass, "lowpass" | "highpass") =>
        {
            if *domain == "time" {
                vec!["10d ".into(), "30d ".into(), "60d ".into()]
            } else {
                vec!["500km ".into(), "1000km ".into(), "2000km ".into()]
            }
        }
        [domain, _, "bandpass"] if matches!(*domain, "time" | "space" | "lon" | "lat") => {
            if *domain == "time" {
                vec!["10d ".into(), "30d ".into(), "60d ".into()]
            } else {
                vec!["500km ".into(), "1000km ".into(), "2000km ".into()]
            }
        }
        _ => return None,
    };
    Some(labels(choices, token))
}

#[derive(Debug, Clone)]
pub(super) struct Completion {
    pub before: Line,
    target: Range<usize>,
    axis: Option<Axis>,
    common: String,
    unit: String,
    matches: Matches,
    selected: Option<usize>,
}

impl Completion {
    // カーソルのある語だけを置き換える。時刻の空白は日時の一部として扱う。
    fn target(before: &Line) -> (&str, Range<usize>, Range<usize>) {
        let front = &before.text[..before.cursor];
        let part = super::current_command(front);
        let offset = front.len() - part.len();
        let end_of_part = offset
            + super::command_parts(&before.text[offset..])
                .next()
                .unwrap()
                .len();
        let input = part.trim_start();
        let (cmd, rest) = input.split_once(char::is_whitespace).unwrap_or(("", input));
        let cmd = if cmd == "plev" { "lev" } else { cmd };
        let token = if !matches!(cmd, "time" | "lev") {
            rest.rsplit(char::is_whitespace).next().unwrap_or_default()
        } else {
            rest.trim_start()
        };
        let start = front.len() - token.len();
        let suffix = &before.text[before.cursor..end_of_part];
        let end = if matches!(cmd, "time" | "lev") {
            end_of_part
        } else {
            before.cursor + suffix.find(char::is_whitespace).unwrap_or(suffix.len())
        };
        (cmd, start..end, offset..end_of_part)
    }

    // 範囲のうち編集中の端点だけを差し替える。12:00Z の : は区切りではない。
    fn endpoint(before: &Line, axis: Axis, target: &mut Range<usize>) {
        let arg = &before.text[target.clone()];
        if let Ok(Some((a, b))) = crate::commands::endpoints(axis, arg)
            && !(a.is_empty() && b.is_empty())
        {
            // 「2025-01-01 12:」「12:0」のように分を入力している途中も日時を補完する。
            if axis == Axis::Time
                && a.split_once(' ')
                    .is_some_and(|(_, h)| h.len() == 2 && h.bytes().all(|c| c.is_ascii_digit()))
                && arg[a.len()..].starts_with(':')
                && b.len() < 2
                && b.bytes().all(|c| c.is_ascii_digit())
            {
                return;
            }
            let left = target.start + a.len();
            let right = target.start + arg.trim_end().len() - b.len();
            if before.cursor >= right {
                target.start = right;
            } else if before.cursor <= left {
                target.end = left;
            }
        }
    }

    pub fn start(before: &Line, meta: &Meta, base: usize, fields: &[String]) -> Option<Self> {
        let (cmd, mut target, part) = Self::target(before);
        let segment = &before.text[part.clone()];
        if segment.trim_start().starts_with('!') {
            return None;
        }
        let compact = cmd != "time";
        let args = before.text[part.start..target.start]
            .split_whitespace()
            .skip(1)
            .map(|a| match (cmd, a) {
                ("axes", "z") | ("axes" | "mean" | "integral" | "batch", "plev") => "lev",
                _ => a,
            })
            .collect::<Vec<_>>();
        let mut batch_choices = Vec::new();
        let token = &before.text[target.start..before.cursor];
        let cmd = match cmd {
            "mean" | "integral" if !args.is_empty() => args[0],
            "ts" | "period"
                if args.is_empty()
                    && shortcuts::arguments(cmd)
                        .iter()
                        .any(|s| s.starts_with(token)) =>
            {
                cmd
            }
            "ts" | "coords" => match args.len() {
                0 => "lon",
                1 if segment.split_whitespace().count() > 4 => "lon",
                2 if segment.split_whitespace().count() <= 4 => "lev",
                1..=3 => "lat",
                4 => "lev",
                _ => return None,
            },
            "period" | "playback" if args.len() < 2 => "time",
            "region" if args.len() < 2 => "lon",
            "region" if args.len() < 4 => "lat",
            "axes" if args.len() >= 2 => Axis::ALL
                .into_iter()
                .filter(|a| {
                    !args[..2].contains(&a.name())
                        && match a {
                            Axis::Time => !meta.times.is_empty(),
                            Axis::Z => !meta.levels.is_empty(),
                            _ => true,
                        }
                })
                .nth(args.len() - 2)?
                .name(),
            "batch" => {
                let prefix = &before.text[part.start..before.cursor];
                if super::command_end(prefix) < prefix.len() {
                    return None;
                }
                let mut slot = cmd;
                if let Some(i) = args.iter().rposition(|a| matches!(*a, "time" | "lev")) {
                    let bounds = &args[i + 1..];
                    let axis = if args[i] == "time" {
                        Axis::Time
                    } else {
                        Axis::Z
                    };
                    let keyword = !token.is_empty()
                        && ["all", "png", "pdf", "time", "lev"]
                            .iter()
                            .any(|s| s.starts_with(token));
                    if bounds.is_empty() && !keyword
                        || matches!(bounds, [s] if matches!(crate::commands::endpoints(axis, s), Ok(None)))
                    {
                        slot = args[i];
                    } else if bounds.is_empty() {
                        batch_choices.push("all ");
                    }
                    batch_choices.extend(["png ", "pdf "]);
                }
                if meta.nt() > 1 && !args.contains(&"time") {
                    batch_choices.push("time ");
                }
                if meta.nz() > 1 && !args.contains(&"lev") {
                    batch_choices.push("lev ");
                }
                slot
            }
            _ => cmd,
        };
        let axis = Axis::ALL.into_iter().find(|a| a.name() == cmd);
        if let Some(axis) = axis {
            Self::endpoint(before, axis, &mut target);
        }
        let token = &before.text[target.start..before.cursor];
        let mut unit = String::new();
        let matches = match cmd {
            "" => commands(token),
            "vars" | "main" | "overlay" | "wind" | "convergence" | "divergence" | "curl" => {
                // 入力ファイル由来の候補が、確定時に別の命令へ分かれないようにする。
                labels(
                    fields.iter().map(|s| {
                        if s.contains([';', '|']) {
                            s.replace('\\', "\\\\")
                                .replace(';', "\\;")
                                .replace('|', "\\|")
                        } else {
                            s.clone()
                        }
                    }),
                    token,
                )
            }
            "mean" | "integral" => labels(
                shortcuts::arguments(cmd)
                    .into_iter()
                    .map(|a| format!("{a} ")),
                token,
            ),
            "axes" if args.len() < 2 => labels(
                shortcuts::arguments(cmd)
                    .into_iter()
                    .filter(|a| match a.as_str() {
                        "time" => !meta.times.is_empty(),
                        "lev" => !meta.levels.is_empty(),
                        "map" => args.is_empty(),
                        _ => true,
                    })
                    .filter(|a| !args.contains(&a.as_str()))
                    .map(|a| if a == "map" { a } else { format!("{a} ") }),
                token,
            ),
            "math" if args.is_empty() => labels(["reset"], token),
            "unit" if args.is_empty() => {
                let mut choices = crate::units::choices(meta);
                if choices.iter().any(|s| s == "W/m²") {
                    choices.push("interval".into());
                }
                choices.extend(["auto".to_owned(), "native".to_owned()]);
                labels(choices.iter().map(|u| crate::units::display(u)), token)
            }
            "resample" if args.len() == 1 => labels(["mean", "sum"], token),
            "filter" => filter_completion(&args, token)?,
            "batch" => labels(batch_choices, token),
            "vector" if matches!(args.as_slice(), [] | ["color"] | [_, _]) => {
                let mut choices = vec!["auto"];
                if args.is_empty() {
                    choices.extend(["spacing ", "length ", "color "]);
                }
                choices.extend(crate::render::wind::COLORS.iter().map(|c| c.0));
                labels(choices, token)
            }
            "contour"
                if args.is_empty()
                    || args == ["color"]
                    || args == ["labels"]
                    || matches!(args.as_slice(), [first] if *first != "width")
                    || matches!(args.as_slice(), [first, _] if *first != "width") =>
            {
                let mut choices = vec!["auto"];
                if args.is_empty() {
                    choices.extend(["width ", "color ", "labels "]);
                    choices.extend(crate::render::wind::COLORS.iter().map(|c| c.0));
                } else if args == ["labels"] {
                    choices.extend(["on", "off"]);
                } else if args == ["color"] {
                    choices.extend(crate::render::wind::COLORS.iter().map(|c| c.0));
                } else if args.len() == 2 {
                    choices.extend(["on", "off"]);
                } else {
                    choices.extend(crate::render::wind::COLORS.iter().map(|c| c.0));
                }
                labels(choices, token)
            }
            "lon" | "lat" | "lev" | "time"
                if token.starts_with(|c: char| c.is_ascii_alphabetic()) =>
            {
                let ends: &[&str] = match cmd {
                    "lon" => &["westernmost", "easternmost"],
                    "lat" => &["southernmost", "northernmost"],
                    "lev" => &["bottom", "top", "lowest", "highest"],
                    _ => &["earliest", "latest", "oldest", "newest"],
                };
                labels(
                    ends.iter()
                        .copied()
                        .chain(["first", "last", "min", "max", "all"]),
                    token,
                )
            }
            "lon" | "lat" | "lev" | "time"
                if token.starts_with('#') || (cmd == "time" && token.is_empty()) =>
            {
                let n = match cmd {
                    "lon" => meta.nx(),
                    "lat" => meta.ny(),
                    "lev" => meta.levels.len(),
                    _ => meta.times.len(),
                };
                let digits = token.strip_prefix('#').unwrap_or("");
                let from_end = digits.starts_with('-');
                let base = if from_end { 1 } else { base };
                let digits = digits.strip_prefix('-').unwrap_or(digits);
                let spans = index_spans(digits, n, base)?;
                Matches::Indices {
                    base,
                    from_end,
                    spans,
                }
            }
            "lon" | "lat" | "lev" => {
                let axis = match cmd {
                    "lon" => &meta.lon,
                    "lat" => &meta.lat,
                    _ => {
                        unit = meta.z_unit.clone();
                        &meta.levels
                    }
                };
                let names = axis.iter().map(|&v| {
                    let v = if cmd == "lon" && v > 360. {
                        v.rem_euclid(360.)
                    } else {
                        v
                    };
                    if (v as f32) as f64 == v {
                        (v as f32).to_string()
                    } else {
                        v.to_string()
                    }
                });
                Matches::Labels(names.filter(|s| s.starts_with(token)).collect())
            }
            "time" => {
                // 秒が0のときだけ省略されるので、比較時は末尾の Z を外す。
                let prefix = token.trim_end_matches('Z');
                let a = meta
                    .times
                    .partition_point(|t| date(t, compact).trim_end_matches('Z') < prefix);
                let n = meta.times[a..].partition_point(|t| date(t, compact).starts_with(token));
                Matches::Dates(a..a + n, compact)
            }
            _ if args.is_empty() => labels(shortcuts::arguments(cmd), token),
            _ => return None,
        };
        let common = match &matches {
            Matches::Labels(labels) => common_prefix(labels.iter().map(String::as_str))?,
            Matches::Indices { .. } => {
                if token.is_empty() {
                    "#".into()
                } else {
                    token.into()
                }
            }
            Matches::Dates(range, compact) => {
                let values = meta.times.get(range.clone())?;
                common_prefix([
                    date(values.first()?, *compact).as_str(),
                    date(values.last()?, *compact).as_str(),
                ])?
            }
        };
        Some(Self {
            before: before.clone(),
            target,
            axis,
            common,
            unit,
            matches,
            selected: None,
        })
    }

    pub fn len(&self) -> usize {
        match &self.matches {
            Matches::Labels(items) => items.len(),
            Matches::Indices { spans, .. } => spans.iter().map(Range::len).sum(),
            Matches::Dates(range, _) => range.len(),
        }
    }

    fn item(&self, mut i: usize, times: &[Stamp]) -> String {
        match &self.matches {
            Matches::Labels(items) => items[i].clone(),
            Matches::Indices {
                spans,
                base,
                from_end,
            } => {
                for span in spans {
                    if i < span.len() {
                        let sign = if *from_end { "-" } else { "" };
                        return format!("#{sign}{}", span.start + i + base);
                    }
                    i -= span.len();
                }
                unreachable!("候補の範囲外")
            }
            Matches::Dates(range, compact) => times
                .get(range.start + i)
                .map(|t| date(t, *compact))
                .unwrap_or_default(),
        }
    }

    pub fn cycle(&mut self, reverse: bool) {
        let n = self.len();
        self.selected = Some(match (reverse, self.selected) {
            (true, i) => (i.unwrap_or(0) + n - 1) % n,
            (false, None) => 0,
            (false, Some(i)) => (i + 1) % n,
        });
    }

    pub fn line(&self, meta: &Meta) -> Line {
        let token = self
            .selected
            .map(|i| self.item(i, &meta.times))
            .unwrap_or_else(|| self.common.clone());
        let mut line = self.before.clone();
        let mut range = self.target.clone();
        if token.ends_with(' ') {
            range.end = line.text.len() - line.text[range.end..].trim_start().len()
        }
        line.cursor = range.start + token.len();
        line.text.replace_range(range, &token);
        line
    }

    pub fn feedback(&self, meta: Option<&Meta>) -> String {
        let n = self.len();
        let capacity = if matches!(self.matches, Matches::Dates(..)) {
            2
        } else {
            5
        };
        let start = self
            .selected
            .unwrap_or(0)
            .saturating_sub(capacity / 2)
            .min(n.saturating_sub(capacity));
        let end = (start + capacity).min(n);
        let mut names = Vec::new();
        if start > 0 {
            names.push("…".into())
        }
        for i in start..end {
            let s = self.item(i, meta.map_or(&[][..], |m| m.times.as_slice()));
            let label = s.trim_end();
            names.push(if Some(i) == self.selected {
                format!("[{label}]")
            } else {
                label.into()
            });
        }
        if end < n {
            names.push("…".into())
        }
        if !self.unit.is_empty() {
            names.push(self.unit.clone())
        }
        names.join("  ")
    }

    pub fn renumber(&mut self, old: usize, new: usize) -> bool {
        self.before.renumber(old, new);
        let (_, mut target, _) = Self::target(&self.before);
        if let Some(axis) = self.axis {
            Self::endpoint(&self.before, axis, &mut target);
        }
        self.target = target;
        if let Matches::Indices {
            base,
            from_end: false,
            ..
        } = &mut self.matches
        {
            *base = new;
            return true;
        }
        false
    }
}

fn common_prefix<'a>(items: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let mut iter = items.into_iter();
    let mut common = iter.next()?;
    for item in iter {
        while !item.starts_with(common) {
            common = &common[..common.char_indices().next_back()?.0];
        }
    }
    Some(common.to_owned())
}

// 例　初期番号1、入力 #2 は位置 1、19..29、199..299、… に対応。
fn index_spans(digits: &str, n: usize, base: usize) -> Option<Vec<Range<usize>>> {
    if n == 0 {
        return None;
    }
    if digits.is_empty() {
        return Some(std::iter::once(0..n).collect());
    }
    if digits == "0" && base == 0 {
        return Some(std::iter::once(0..1).collect());
    }
    if digits.starts_with('0') || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let end = n + base;
    let mut lo = digits.parse::<usize>().ok()?;
    let mut hi = lo.saturating_add(1);
    let mut spans = Vec::new();
    while lo < end {
        spans.push(lo - base..hi.min(end) - base);
        lo = lo.saturating_mul(10);
        hi = hi.saturating_mul(10);
    }
    (!spans.is_empty()).then_some(spans)
}
