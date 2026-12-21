//! ファイル由来の変数名は操作に残し、図では英語の物理量名と記号を組み合わせる。
use crate::{
    analysis::Analysis,
    model::Meta,
    view::{Axis, View},
};
use std::ops::Range;

fn base(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

/// 単文字の物理量記号と、鉛直位置などを添えた t2m, u10, 10v の記号部分。
fn symbol(s: &str) -> Option<Range<usize>> {
    let offset = s.len() - s.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let letter = s[offset..].chars().next()?;
    if !(letter.is_ascii_alphabetic() || matches!(letter,'Α'..='Ω'|'α'..='ω')) {
        return None;
    }
    let end = offset + letter.len_utf8();
    let rest = &s[end..];
    let suffix = rest.trim_start_matches('_').trim_end_matches(['m', 'h']);
    (rest.is_empty() || !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()))
        .then_some(offset..end)
}

/// NetCDF のグループ名を含め、UTF-8 のバイト位置で返す。
pub(crate) fn variable_symbol(name: &str) -> Option<Range<usize>> {
    let id = base(name);
    let offset = name.len() - id.len();
    symbol(id).map(|r| offset + r.start..offset + r.end)
}

/// 値・単位や注記の中に変数名と同じ字があっても、追加した記号だけを斜体にする。
#[derive(Default)]
pub(crate) struct Label {
    pub text: String,
    pub italic: Vec<Range<usize>>,
}
impl Label {
    pub fn variable(&mut self, id: &str) {
        if let Some(r) = variable_symbol(id) {
            let start = self.text.len();
            self.italic.push(start + r.start..start + r.end);
        }
        self.text.push_str(id);
    }

    pub fn field(&mut self, m: &Meta, display: fn(&Meta) -> String) {
        let label = display(m);
        let id = base(&m.name);
        if label == id {
            self.variable(id)
        } else if let Some(lead) = label
            .strip_suffix(')')
            .and_then(|s| s.strip_suffix(id))
            .filter(|s| s.ends_with('('))
        {
            self.text.push_str(lead);
            self.variable(id);
            self.text.push(')');
        } else {
            self.text.push_str(&label);
        }
    }

    pub fn wind(&mut self, a: &Meta, b: &Meta) {
        self.pair("Wind", a, b)
    }

    fn pair(&mut self, name: &str, a: &Meta, b: &Meta) {
        self.text.push_str(name);
        self.text.push_str(" (");
        self.variable(base(&a.name));
        self.text.push_str(", ");
        self.variable(base(&b.name));
        self.text.push(')');
    }

    /// 派生量を元の変数名だけで表示すると、例えば渦度が東西風に見える。
    pub fn result(&mut self, v: &View, fields: &[Meta], id: usize) {
        if v.analysis.derived() && id == v.var {
            self.derived(v, fields, compact);
        } else {
            self.variable(&fields[id].name);
        }
    }

    pub(super) fn derived(&mut self, v: &View, fields: &[Meta], display: fn(&Meta) -> String) {
        use Analysis::*;
        let m = &fields[v.var];
        let operation = match v.analysis {
            Convergence(i) => return self.pair("Horizontal convergence", m, &fields[i]),
            Divergence(i) => return self.pair("Horizontal divergence", m, &fields[i]),
            Curl(i) => return self.pair("Vertical vorticity", m, &fields[i]),
            Gradient(Axis::Lon) => "Zonal gradient",
            Gradient(Axis::Lat) => "Meridional gradient",
            Gradient(Axis::Time) => "Time derivative",
            Gradient(Axis::Z) => match crate::units::canonical(&m.z_unit) {
                Some("Pa" | "hPa") => "Pressure derivative",
                _ => "Vertical gradient",
            },
            GradMag => "Horizontal gradient magnitude",
            Integral { axis, .. } => match axis {
                Axis::Lon => "Zonal integral",
                Axis::Lat => "Meridional integral",
                Axis::Time => "Time integral",
                Axis::Z => "Vertical integral",
            },
            None | Mean(_) => return self.field(m, display),
        };
        self.text.push_str(operation);
        self.text.push_str(" of ");
        let start = self.text.len();
        self.field(m, display);
        // 物理量名は文中の小文字にし、記号や IMERG などの略称は変更しない。
        let field = &mut self.text[start..];
        if field != base(&m.name)
            && field.as_bytes().get(1).is_some_and(u8::is_ascii_lowercase)
            && let Some(first) = field.get_mut(..1)
        {
            first.make_ascii_lowercase();
        }
    }
}

fn useful(s: &str) -> bool {
    !s.is_empty()
        && !["unknown", "undefined", "missing", "none", "n/a", "~"]
            .iter()
            .any(|x| s.eq_ignore_ascii_case(x))
        && s.chars().any(|c| c.is_ascii_alphabetic())
        && !s.chars().any(|c| matches!(c,'ぁ'..='ヿ'|'一'..='鿿'))
}

fn readable(raw: &str) -> String {
    let mut words = raw
        .split(|c: char| c == '_' || c.is_whitespace())
        .filter(|x| !x.is_empty())
        .map(|x| match x {
            "toa" => "TOA",
            "sst" => "SST",
            "uv" => "UV",
            "co2" => "CO₂",
            "o3" => "O₃",
            "lwe" => "Liquid water equivalent",
            other => other,
        })
        .collect::<Vec<_>>()
        .join(" ");
    if let Some(first) = words.get_mut(0..1) {
        first.make_ascii_uppercase()
    }
    words
}

pub fn description(m: &Meta) -> String {
    for text in [&m.standard_name, &m.long_name] {
        let text = text.trim();
        if useful(text) && symbol(text).is_none() {
            return readable(text);
        }
    }
    let id = base(&m.name);
    if symbol(id).is_some() || !useful(id) {
        String::new()
    } else {
        readable(id)
    }
}

// 同名の系列があるときだけ、メンバーや予報初期時刻など異なる項目を示す。
pub fn series(fields: &[Meta], i: usize) -> String {
    let m = &fields[i];
    let mut peers = fields
        .iter()
        .filter(|v| v.name == m.name && v.variant != m.variant)
        .peekable();
    if peers.peek().is_none() {
        return String::new();
    }
    m.variant
        .split(", ")
        .filter(|part| {
            !part.is_empty()
                && peers
                    .clone()
                    .any(|other| !other.variant.split(", ").any(|p| p == *part))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn identity(m: &Meta, tag: &str) -> String {
    let mut label = m.name.clone();
    if !m.units.is_empty() {
        label.push_str(&format!(" [{}]", crate::units::display(&m.units)))
    }
    if !tag.is_empty() {
        label.push_str(&format!("   {tag}"))
    }
    let desc = description(m);
    if !desc.is_empty() && !desc.eq_ignore_ascii_case(&readable(base(&m.name))) {
        label.push_str(&format!("   {desc}"))
    }
    label
}
pub fn choice(m: &Meta) -> String {
    identity(m, &m.variant)
}
/// 同じ識別子と系列名でも、格子などが異なるファイルの選択肢を区別する。
pub fn option(fields: &[Meta], sources: &[String], i: usize) -> String {
    let m = &fields[i];
    let mut tag = series(fields, i);
    if fields
        .iter()
        .enumerate()
        .any(|(j, p)| i != j && p.name == m.name && p.variant == m.variant)
    {
        let path = sources
            .get(i)
            .and_then(|s| std::path::Path::new(s).file_name())
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        tag = format!("{path}   {}×{}   {tag}", m.nx(), m.ny());
    }
    // 選択肢はファイルの識別子を優先し、曖昧なときだけ区別を添える。
    if tag.trim().is_empty() {
        m.name.clone()
    } else {
        format!("{}   {}", m.name, tag.trim())
    }
}

/// 表示幅が狭いときも物理量を一意に読めるように、短い識別子を残す。
pub(super) fn compact(m: &Meta) -> String {
    let id = base(&m.name);
    let label = name(m);
    if id.chars().count() < label.chars().count() {
        id.into()
    } else {
        label
    }
}

pub fn name(m: &Meta) -> String {
    let id = base(&m.name);
    let desc = description(m);
    if desc.is_empty() {
        return id.into();
    }
    if symbol(id).is_some()
        || (id.len() <= 6
            && !desc
                .to_ascii_lowercase()
                .split_whitespace()
                .any(|x| x.eq_ignore_ascii_case(id))
            && !desc.eq_ignore_ascii_case(&readable(id)))
    {
        format!("{desc} ({id})")
    } else {
        desc
    }
}
pub fn wind(a: &Meta, b: &Meta) -> String {
    let mut label = Label::default();
    label.wind(a, b);
    label.text
}

pub fn symbols<'a>(fields: impl Iterator<Item = &'a Meta>) -> Vec<String> {
    name_symbols(fields.map(|m| base(&m.name)))
}

pub(crate) fn name_symbols<'a>(items: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut names = Vec::new();
    for item in items {
        if variable_symbol(item).is_some() && !names.iter().any(|s| s == item) {
            names.push(item.to_owned())
        }
    }
    names
}

/// 操作パネルの候補と一致する識別子だけに適用する。単位、パスの一部、語中は対象外。
pub fn spans(text: &str, names: &[String]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    if names.is_empty() {
        return out;
    }
    let mut start = 0;
    let mut unit = false;
    for (end, c) in text.char_indices().chain([(text.len(), ' ')]) {
        if !c.is_alphanumeric() && !matches!(c, '_' | '/' | '.' | '-') {
            let token = &text[start..end];
            if !unit
                && names.iter().any(|s| s == token)
                && let Some(r) = variable_symbol(token)
            {
                out.push(start + r.start..start + r.end)
            }
            if c == '[' {
                unit = true
            } else if c == ']' {
                unit = false
            }
            start = end + c.len_utf8();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn meta(id: &str, standard: &str, long: &str) -> Meta {
        Meta {
            name: id.into(),
            standard_name: standard.into(),
            long_name: long.into(),
            ..Default::default()
        }
    }
    #[test]
    fn cf_and_long_names_stay_english_and_roman() {
        let t = meta("t", "air_temperature", "Temperature");
        assert_eq!(name(&t), "Air temperature (t)");
        assert_eq!(compact(&t), "t");
        assert_eq!(
            compact(&meta("Temperature", "", "Temperature")),
            "Temperature"
        );
        assert_eq!(
            name(&meta("q", "specific_humidity", "")),
            "Specific humidity (q)"
        );
        assert_eq!(name(&meta("Temperature", "", "Temperature")), "Temperature");
        assert_eq!(
            name(&meta(
                "precipitation",
                "unknown",
                "IMERG half-hourly precipitation rate"
            )),
            "IMERG half-hourly precipitation rate"
        );
        assert_eq!(name(&meta("WindSpeed", "wind_speed", "")), "Wind speed");
        assert_eq!(
            name(&meta("sst", "sea_surface_temperature", "")),
            "Sea surface temperature (sst)"
        );
        assert_eq!(name(&meta("grp/ω", "", "")), "ω");
        assert_eq!(choice(&t), "t   Air temperature");
    }
    #[test]
    fn only_identifiers_are_marked_in_titles_and_readouts() {
        let q = meta("q", "", "Mean of q in m/s");
        let mut label = Label::default();
        label.field(&q, name);
        label.text.push_str("   ");
        label.wind(&meta("level/U", "", ""), &meta("ω", "", ""));
        label.text.push_str("   ");
        label.variable("group/t2m");
        label.text.push_str("  274 K    ");
        label.variable("tcwv");
        label.text.push_str("  12 kg m⁻²");
        assert_eq!(
            label.text,
            "Mean of q in m/s (q)   Wind (U, ω)   group/t2m  274 K    tcwv  12 kg m⁻²"
        );
        let pieces = label
            .italic
            .iter()
            .map(|range| &label.text[range.clone()])
            .collect::<Vec<_>>();
        assert_eq!(pieces, ["q", "U", "ω", "t"]);
        assert_eq!(label.italic[0].start, label.text.find("(q)").unwrap() + 1);
    }

    #[test]
    fn repeated_ids_are_distinguished_before_long_descriptions() {
        let fields = [1, 2].map(|n| Meta {
            variant: format!("isobaricInhPa, member {n}, GRIB2 ecmwf"),
            ..meta("t", "air_temperature", "")
        });
        assert_eq!(option(&fields, &[], 1), "t   member 2");
        assert_eq!(option(&fields[..1], &[], 0), "t");
    }
    #[test]
    fn symbol_ranges_ignore_words_and_units() {
        let fields =
            ["u", "v", "t", "ω", "u10", "2t", "Temperature", "m"].map(|id| meta(id, "", ""));
        let text = "Air temperature (t)  ·  Wind (u, v)   ω   u10  2t  [m s⁻¹] Temperature";
        let pieces = spans(text, &symbols(fields.iter()))
            .into_iter()
            .map(|r| &text[r])
            .collect::<Vec<_>>();
        assert_eq!(pieces, ["t", "u", "v", "ω", "u", "t"]);
    }
    #[test]
    fn v042_symbol_ranges_preserve_subscripts_and_exclude_units() {
        let fields = [
            "2t", "t2m", "u10", "v_10m", "z500", "ω", "U", "V", "q", "z", "t", "w", "tcwv",
            "precip", "sst", "PV", "o3", "O3", "10m", "2h", "t3hm", "1t2", "grp/u", "m", "s", "K",
        ]
        .map(|id| meta(id, "", ""));
        let text = "2t t2m u10 v_10m z500 ω U V q z t w tcwv precip sst PV o3 O3 10m 2h t3hm 1t2 grp/u   t.nc   /archive/U/file.nc   [K m s⁻¹ 10m 2h]";
        let ids = name_symbols(fields.iter().map(|m| m.name.as_str()));
        let parts = spans(text, &ids)
            .into_iter()
            .map(|r| &text[r])
            .collect::<Vec<_>>();
        assert_eq!(
            parts,
            [
                "t", "t", "u", "v", "z", "ω", "U", "V", "q", "z", "t", "w", "o", "O", "m", "h",
                "t", "t", "u"
            ]
        );
    }
}
