//! キーワードだけを大文字・小文字不問にする。パス・変数名・単位の表記は保つ。
use super::clock;
use crate::time::{Calendar, Stamp};
use anyhow::{Context, Result, bail, ensure};
use std::{collections::HashSet, path::Path};

#[derive(Default)]
pub(super) struct Options {
    pub big: Option<bool>,
    pub sequential: bool,
    pub template: bool,
    pub calendar: Calendar,
    yrev: bool,
    zrev: bool,
}
impl Options {
    fn add(&mut self, text: &str) -> Result<()> {
        ensure!(!text.is_empty(), "OPTIONS に値がありません");
        for option in text.split_whitespace() {
            let name = option.to_ascii_lowercase();
            match name.as_str() {
                "template" => self.template = true,
                "sequential" => self.sequential = true,
                "yrev" => self.yrev = true,
                "zrev" => self.zrev = true,
                "365_day_calendar" => self.calendar = Calendar::NoLeap,
                "little_endian" | "big_endian" | "byteswapped" => {
                    let big = name == "big_endian"
                        || (name == "byteswapped" && cfg!(target_endian = "little"));
                    ensure!(
                        self.big.is_none_or(|b| b == big),
                        "バイト順の指定が矛盾しています"
                    );
                    self.big = Some(big);
                }
                _ => bail!("未対応の OPTIONS です。{option}"),
            }
        }
        Ok(())
    }
}
pub(super) struct Variable {
    pub name: String,
    pub long_name: String,
    pub standard_name: String,
    pub units: String,
    pub levels: Vec<f64>,
}
pub(super) struct Descriptor {
    pub pattern: String,
    pub options: Options,
    pub header: u64,
    pub undef: f64,
    pub lon: Vec<f64>,
    pub lat: Vec<f64>,
    pub z_unit: String,
    pub z_down: bool,
    pub times: Vec<Stamp>,
    pub vars: Vec<Variable>,
}

type Line<'a> = (usize, &'a str);
fn split(s: &str) -> (&str, &str) {
    s.split_once(char::is_whitespace)
        .map(|(key, rest)| (key, rest.trim_start()))
        .unwrap_or((s, ""))
}
fn number(s: &str) -> Result<f64> {
    let x: f64 = s.parse()?;
    ensure!(x.is_finite(), "座標値が不正です");
    Ok(x)
}
fn coordinates<'a>(s: &str, lines: &mut impl Iterator<Item = Line<'a>>) -> Result<Vec<f64>> {
    let (n, rest) = split(s);
    let n = n.parse::<u32>()? as usize;
    ensure!(n > 0, "格子点数には正の整数が必要です");
    let (kind, values) = split(rest);
    match kind.to_ascii_lowercase().as_str() {
        "linear" => {
            let (begin, step) = split(values);
            let (begin, step) = (number(begin)?, number(step)?);
            ensure!(step != 0. || n == 1, "格子間隔が0です");
            Ok((0..n).map(|i| begin + (i as f64) * step).collect())
        }
        "levels" => {
            let mut axis = Vec::new();
            let mut row = values;
            loop {
                for word in row.split_whitespace() {
                    axis.push(number(word).with_context(|| format!("LEVELS {row}"))?)
                }
                if axis.len() >= n {
                    break;
                }
                row = lines.next().context("LEVELS の座標が不足しています")?.1;
            }
            ensure!(axis.len() == n, "LEVELS の座標が多すぎます");
            Ok(axis)
        }
        _ => bail!("空間軸には LINEAR または LEVELS を指定してください"),
    }
}

fn variable(text: &str, levels: &[f64], reverse: bool) -> Result<Variable> {
    let (name, rest) = split(text);
    let (count, rest) = split(rest);
    let (code, description) = split(rest);
    let n: usize = count.parse()?;
    ensure!(n <= levels.len(), "変数の層数が ZDEF を超えています");
    // 単一の数値は旧来のプレースホルダー。-1,... は独自の格納順や整数型を表す。
    ensure!(
        code.parse::<u32>().is_ok() && !name.contains("=>"),
        "標準の32 bit 浮動小数点配列だけに対応しています"
    );
    let (long_name, units) = description
        .strip_suffix(']')
        .and_then(|s| s.rsplit_once('['))
        .unwrap_or((description, ""));
    let mut levels = levels[..n].to_vec();
    if reverse {
        levels.reverse()
    }
    Ok(Variable {
        name: name.into(),
        long_name: long_name.trim().into(),
        standard_name: String::new(),
        units: units.trim().into(),
        levels,
    })
}

pub(super) fn parse(path: &Path, text: &str) -> Result<Descriptor> {
    let text = text.trim_start_matches('\u{feff}');
    // GrADS の属性コメントは任意の行に現れる。連続する LEVELS などの一部には数えない。
    let mut attrs = std::collections::HashMap::new();
    for line in text.lines().map(str::trim) {
        let (mark, tail) = split(line);
        if mark != "@" {
            continue;
        }
        let (name, tail) = split(tail);
        let (kind, tail) = split(tail);
        let (key, value) = split(tail);
        if kind.eq_ignore_ascii_case("string") && !value.is_empty() {
            attrs.insert(
                (name.to_ascii_lowercase(), key.to_ascii_lowercase()),
                value.trim_matches('"'),
            );
        }
    }
    let attr = |name: &str, key: &str| {
        attrs
            .get(&(name.to_ascii_lowercase(), key.to_string()))
            .copied()
    };
    let mut lines = text
        .lines()
        .enumerate()
        .map(|(n, s)| (n + 1, s.trim()))
        .filter(|(_, s)| !s.is_empty() && !s.starts_with(['*', '#', '@']));
    let context = |(n, s): Line| format!("{}:{n} {s}", path.display());
    let mut used = HashSet::new();
    let mut options = Options::default();
    let (mut dset, mut undef, mut tdef) = (None, None, None);
    let (mut x, mut y, mut z) = (None, None, None);
    let mut vars = vec![];
    let mut header = 0;
    while let Some(line @ (_, s)) = lines.next() {
        let (key, rest) = split(s);
        let key = key.to_ascii_lowercase();
        let mut entry = || -> Result<()> {
            ensure!(
                key == "options" || used.insert(key.clone()),
                "項目が重複しています"
            );
            match key.as_str() {
                "title" => (),
                "dtype" if rest.eq_ignore_ascii_case("binary") => (),
                "options" => options.add(rest)?,
                "dset" => {
                    ensure!(!rest.is_empty() && rest != "^", "DSET が空です");
                    dset = Some((line, rest))
                }
                "undef" => undef = Some(rest.parse::<f64>()?),
                "fileheader" => header = rest.parse()?,
                "xdef" => x = Some(coordinates(rest, &mut lines)?),
                "ydef" => y = Some(coordinates(rest, &mut lines)?),
                "zdef" => z = Some(coordinates(rest, &mut lines)?),
                "tdef" => tdef = Some((line, rest)),
                "vars" => {
                    let n = rest.parse::<usize>()?;
                    ensure!(n > 0, "VARS の変数数には正の整数が必要です");
                    for _ in 0..n {
                        let var = lines.next().context("変数の記述が不足しています")?;
                        ensure!(
                            !var.1.eq_ignore_ascii_case("endvars"),
                            "変数の記述が不足しています"
                        );
                        vars.push(var);
                    }
                    let end = lines.next().context("ENDVARS がありません")?;
                    ensure!(
                        end.1.eq_ignore_ascii_case("endvars"),
                        "ENDVARS が必要です。{}",
                        context(end)
                    );
                }
                _ => bail!("GrADS バイナリでは未対応の指定です。{key}"),
            }
            Ok(())
        };
        entry().with_context(|| context(line))?;
    }
    let (tline, args) = tdef.context("TDEF がありません")?;
    let times = clock::axis(args, options.calendar).with_context(|| context(tline))?;
    let (dline, pattern) = dset.context("DSET がありません")?;
    if options.template {
        clock::expand(pattern, times[0]).with_context(|| context(dline))?;
    }
    let lon = x.context("XDEF がありません")?;
    let mut lat = y.context("YDEF がありません")?;
    if options.yrev {
        lat.reverse()
    }
    let mut levels = z.context("ZDEF がありません")?;
    let unit = attr("lev", "units").unwrap_or("hPa");
    let (z_unit, down) = match unit.to_ascii_lowercase().as_str() {
        "pa" | "pascal" | "pascals" => {
            for z in &mut levels {
                *z /= 100.;
            }
            ("hPa", true)
        }
        "mb" | "mbar" | "millibar" | "millibars" | "hpa" => ("hPa", true),
        "m" | "meter" | "metre" | "meters" | "metres" => ("m", false),
        "km" => ("km", false),
        "sigma" | "1" => (unit, true),
        _ => (unit, false),
    };
    let z_down = match attr("lev", "positive")
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        None => down,
        Some("up") if z_unit != "hPa" => false,
        Some("down") => true,
        _ => bail!("ctl の lev 属性 positive と units を確認してください"),
    };
    ensure!(!vars.is_empty(), "VARS がありません");
    let mut names = HashSet::new();
    let vars = vars
        .into_iter()
        .map(|line| {
            let mut var = variable(line.1, &levels, options.zrev).with_context(|| context(line))?;
            if let Some(s) = attr(&var.name, "standard_name") {
                var.standard_name = s.to_string()
            }
            if let Some(s) = attr(&var.name, "long_name") {
                var.long_name = s.to_string()
            }
            if let Some(s) = attr(&var.name, "units") {
                var.units = s.to_string()
            }
            ensure!(
                names.insert(var.name.to_ascii_lowercase()),
                "{} 変数名が重複しています",
                context(line)
            );
            Ok(var)
        })
        .collect::<Result<_>>()?;
    Ok(Descriptor {
        pattern: pattern.into(),
        options,
        header,
        undef: undef.context("UNDEF がありません")?,
        lon,
        lat,
        z_unit: z_unit.to_owned(),
        z_down,
        times,
        vars,
    })
}
