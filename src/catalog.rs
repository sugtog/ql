//! パス列と登録名を、各物理量の全収録期間と通常表示の期間に分けて解決する。
use crate::color::{Kind, classify};
use crate::model::{Meta, Source};
use anyhow::{Context, Result, bail, ensure};
use glob::{MatchOptions, Paths, glob_with};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::ops::Range;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

mod align;
pub(crate) mod headers;
mod merge;
mod registry;
mod regrid;
pub use align::{align, align_catalog};
pub(crate) use align::{display_fields, same_grid};
pub use registry::{open_reference, registered, registered_vars};

#[cfg(test)]
mod tests;

/// まだ値や座標を開いていないものも含む候補。対は登録名とファイル内の変数名。
#[derive(Default, Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Inventory {
    #[default]
    Files,
    Dataset {
        name: String,
        vars: Vec<(String, String)>,
    },
}

#[derive(Default)]
pub struct Catalog {
    pub fields: Vec<Source>,
    /// 各 field 内の時刻位置。気候値はこの範囲外の年も参照できる。
    pub periods: Vec<Range<usize>>,
    pub warnings: Vec<String>,
}

impl Catalog {
    /// 主変数の水平格子を使うと利用者が確認した組だけを補間する。
    pub(crate) fn match_grid(&mut self, shared: &[usize]) -> Result<()> {
        if shared.len() > 1 {
            regrid::prepare(self, shared)?;
        }
        Ok(())
    }
}

pub fn validate(args: &[String]) -> Result<()> {
    let usage = "vl PATH...、vl -d [VAR,...] DATASET または vl -g era5 [VAR,...] [PERIOD]";
    ensure!(
        !args.is_empty() && !args.iter().any(String::is_empty),
        "{usage}"
    );
    if crate::cloud::requested(args) {
        return crate::cloud::validate(args);
    }
    if args[0] == "-d" {
        ensure!(args.len() >= 2, "{usage}");
        variables(&args[1..args.len() - 1])?;
        ensure!(!args.last().unwrap().starts_with('-'), "{usage}");
    } else {
        ensure!(!(args.len() == 1 && args[0] == "--"), "{usage}");
        if let Some(arg) = args
            .iter()
            .take_while(|arg| *arg != "--")
            .find(|arg| arg.starts_with('-'))
        {
            bail!("不明なオプション {arg}。パスの先頭が - のときは -- を付けてください。{usage}");
        }
    }
    Ok(())
}

fn variables(args: &[String]) -> Result<Vec<String>> {
    let mut names = Vec::new();
    for arg in args {
        let arg = arg.trim();
        let list = arg
            .strip_prefix('{')
            .and_then(|s| s.strip_suffix('}'))
            .unwrap_or(arg);
        for name in list.split(',').map(str::trim) {
            ensure!(
                !name.is_empty()
                    && !name.starts_with('-')
                    && name != ".."
                    && !name.contains(['{', '}', '*', '?', '[', ']', '/']),
                "変数指定を確認してください。{arg}"
            );
            if !names.iter().any(|s| s == name) {
                names.push(name.to_owned());
            }
        }
    }
    Ok(names)
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Hint {
    units: Option<String>,
    standard_name: Option<String>,
}

#[derive(Default)]
struct Job {
    // ファイルを開く前にパターンと内部変数名を対応づけておく。
    patterns: Vec<(String, Option<String>)>,
    period: Option<[String; 2]>,
    hints: BTreeMap<String, Hint>,
}

impl Job {
    fn direct(args: &[String]) -> Self {
        let dash = args.iter().position(|s| s == "--");
        let patterns = args
            .iter()
            .enumerate()
            .filter(|(i, _)| Some(*i) != dash)
            .map(|(_, p)| (p.clone(), None))
            .collect();
        Self {
            patterns,
            ..Self::default()
        }
    }
}

pub fn open(args: &[String]) -> Result<Catalog> {
    open_checked(args, &|| Ok(()), &Default::default()).map(|(c, _)| c)
}
pub(crate) fn open_checked(
    args: &[String],
    check: &dyn Fn() -> Result<()>,
    input: &crate::engine::ReadOptions,
) -> Result<(Catalog, Inventory)> {
    validate(args)?;
    check()?;
    if crate::cloud::requested(args) {
        let (selected, available) = crate::cloud::selection(args)?;
        let inventory = Inventory::Dataset {
            name: "ERA5".into(),
            vars: available.into_iter().map(|s| (s.clone(), s)).collect(),
        };
        let catalog = if selected.is_empty() {
            Catalog::default()
        } else {
            crate::cloud::open_with(args, check, input)?
        };
        return Ok((catalog, inventory));
    }
    let (job, mut inventory) = if args[0] == "-d" {
        let name = args.last().unwrap();
        let keys = variables(&args[1..args.len() - 1])?;
        let (job, inventory) = registry::selection(name, &keys, check)?;
        if keys.is_empty() {
            return Ok((Catalog::default(), inventory));
        }
        (job, inventory)
    } else {
        (Job::direct(args), Inventory::Files)
    };
    let cache = crate::config::cache_dir();
    let catalog = load_checked(
        job,
        cache.as_deref(),
        |path, from_header| {
            let fields = from_header.unwrap_or_else(|| crate::open_checked(path, check))?;
            if let Inventory::Dataset { vars, .. } = &mut inventory
                && vars.is_empty()
            {
                vars.extend(
                    fields
                        .iter()
                        .map(|s| (s.meta.name.clone(), s.meta.name.clone())),
                );
                vars.sort();
                vars.dedup();
            }
            Ok(fields)
        },
        check,
    )?;
    Ok((catalog, inventory))
}

/// 追加後も同じ引数から範囲の照合・気候値・再現描画をやり直せるようにする。
pub(crate) fn extend(args: &[String], additions: &[String]) -> Result<Vec<String>> {
    ensure!(
        !additions.is_empty() && !additions.iter().any(String::is_empty),
        "追加する変数またはパスを指定してください"
    );
    if crate::cloud::requested(args) {
        return crate::cloud::extend(args, additions);
    }
    if args[0] == "-d" {
        let mut keys = variables(&args[1..args.len() - 1])?;
        let old = keys.len();
        for key in variables(additions)? {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        ensure!(keys.len() > old, "指定した変数はすでに開いています");
        return Ok(vec![
            "-d".into(),
            keys.join(","),
            args.last().unwrap().clone(),
        ]);
    }
    // パスを追加するときに "-d" や "-g" を別の入力方法として解釈しない。
    let mut paths = args.to_owned();
    if !paths.iter().any(|p| p == "--") {
        paths.push("--".into());
    }
    paths.extend_from_slice(additions);
    Ok(paths)
}

fn expand_braces(pattern: &str) -> Result<Vec<String>> {
    let mut expanded = vec![String::new()];
    let mut rest = pattern;
    while let Some((left, right)) = rest.split_once('{') {
        let (choices, tail) = right
            .split_once('}')
            .with_context(|| format!("閉じていない波括弧です。{pattern}"))?;
        ensure!(
            !choices.contains('{') && !left.contains('}'),
            "波括弧の入れ子は指定できません。{pattern}"
        );
        let options = choices.split(',').map(str::trim).collect::<Vec<_>>();
        ensure!(
            options.len() >= 2 && !options.contains(&""),
            "波括弧には候補を列挙してください。{pattern}"
        );
        ensure!(
            expanded.len().saturating_mul(options.len()) <= 65_536,
            "波括弧の組み合わせが多すぎます。{pattern}"
        );
        expanded = expanded
            .into_iter()
            .flat_map(|part| options.iter().map(move |s| format!("{part}{left}{s}")))
            .collect();
        rest = tail;
    }
    ensure!(
        !rest.contains('}'),
        "対応する開き括弧がありません。{pattern}"
    );
    for s in &mut expanded {
        s.push_str(rest);
    }
    Ok(expanded)
}

struct File {
    path: PathBuf,
    names: Vec<String>,
}

fn glob_options() -> MatchOptions {
    MatchOptions {
        require_literal_separator: true,
        require_literal_leading_dot: true,
        ..MatchOptions::new()
    }
}

fn glob(pattern: &str) -> Result<Paths> {
    glob_with(pattern, glob_options())
        .with_context(|| format!("パターンを解釈できません。{pattern}"))
}

fn files(
    job: &Job,
    warnings: &mut Vec<String>,
    check: &dyn Fn() -> Result<()>,
) -> Result<Vec<File>> {
    let mut files = Vec::<File>::new();
    let mut seen = HashMap::new();
    // 同じ配置の複数変数を指定しても、ディレクトリを1度だけ走査する。
    let mut by_pattern = HashMap::new();
    for (pattern, variable) in &job.patterns {
        let names = by_pattern.entry(pattern).or_insert_with(Vec::new);
        if let Some(name) = variable {
            names.push(name);
        }
    }
    for (pattern, _) in &job.patterns {
        let Some(names) = by_pattern.remove(pattern) else {
            continue;
        };
        // シェルが展開済みの実在ファイル名に [] などが含まれていても再展開しない。
        let entries = if !pattern.contains(['{', '}']) || Path::new(pattern).is_file() {
            vec![pattern.clone()]
        } else {
            expand_braces(pattern)?
        };
        for s in entries {
            check()?;
            let mut found = false;
            let mut visit = |p: PathBuf| {
                found = true;
                match fs::metadata(&p) {
                    Ok(meta) if meta.is_file() => {
                        let &mut i = seen.entry((meta.dev(), meta.ino())).or_insert_with(|| {
                            files.push(File {
                                path: p,
                                names: vec![],
                            });
                            files.len() - 1
                        });
                        for &name in &names {
                            if !files[i].names.contains(name) {
                                files[i].names.push(name.clone());
                            }
                        }
                        Ok(())
                    }
                    Ok(_) => Err(format!("通常ファイルではありません。{}", p.display())),
                    Err(e) => Err(format!("{}: {e}", p.display())),
                }
            };
            if s.contains(['*', '?', '[']) && !Path::new(&s).is_file() {
                for entry in glob(&s)? {
                    check()?;
                    if let Err(msg) = entry.map_err(|e| e.to_string()).and_then(&mut visit) {
                        warnings.push(msg);
                    }
                }
            } else if let Err(msg) = visit(s.clone().into()) {
                warnings.push(msg);
            }
            if !found {
                warnings.push(format!("該当ファイルなし。{s}"));
            }
        }
    }
    Ok(files)
}

fn check_dates(path: &Path, m: &Meta, warnings: &mut Vec<String>) {
    let Some(file) = path.file_stem().and_then(|s| s.to_str()) else {
        return;
    };
    if m.times.is_empty() {
        return;
    }
    // 日付の列を含むファイル名は範囲の両端の場合もある。孤立した YYYYMM[DD] だけを検査。
    let mut tokens = file
        .split(['_', '.', '-'])
        .filter(|v| matches!(v.len(), 6 | 8) && v.bytes().all(|c| c.is_ascii_digit()));
    let Some(s) = tokens.next() else { return };
    if tokens.next().is_some() {
        return;
    }
    let year = s[..4].parse::<i32>().unwrap();
    let month = s[4..6].parse::<u8>().unwrap();
    let day = s
        .get(6..)
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<u8>().unwrap());
    if (1600..=2500).contains(&year)
        && (1..=12).contains(&month)
        && day.is_none_or(|d| d > 0 && d <= m.calendar.month_days(year, month))
        && !m
            .times
            .iter()
            .any(|t| t.year == year && t.month == month && day.is_none_or(|d| d == t.day))
    {
        warnings.push(format!(
            "{} の {s} と時刻座標が一致しません。{} 〜 {}",
            path.display(),
            m.times[0],
            m.times[m.times.len() - 1]
        ));
    }
}

fn load(job: Job, mut read: impl FnMut(&Path) -> Result<Vec<Source>>) -> Result<Catalog> {
    load_checked(job, None, |p, _| read(p), &|| Ok(()))
}

type CachedFields = Option<Result<Vec<Source>>>;

// Viloka のヘッダだけを先に復元し、netCDF C ライブラリと時刻結合は従来通り入力順に処理する。
fn cached(input: &[File], cache: Option<&Path>) -> Vec<CachedFields> {
    use rayon::prelude::*;
    let Some(dir) = cache.filter(|_| input.len() >= 8) else {
        return vec![];
    };
    let read = |f: &File| crate::nc::cached(&f.path, dir);
    let Some(first) = read(&input[0]) else {
        return vec![];
    };
    static POOL: std::sync::Once = std::sync::Once::new();
    POOL.call_once(crate::runtime::pool);
    let mut result = vec![Some(first)];
    result.par_extend(input[1..].par_iter().map(read));
    result
}

fn load_checked(
    job: Job,
    cache: Option<&Path>,
    mut read: impl FnMut(&Path, CachedFields) -> Result<Vec<Source>>,
    check: &dyn Fn() -> Result<()>,
) -> Result<Catalog> {
    let mut warnings = Vec::new();
    let mut groups = merge::Groups::default();
    let mut pending: BTreeMap<_, _> = job
        .patterns
        .iter()
        .filter_map(|(pattern, name)| name.as_ref().map(|n| (n.as_str(), pattern)))
        .collect();
    let mut candidates = std::collections::BTreeSet::new();
    let files = files(&job, &mut warnings, check)?;
    const BATCH: usize = 32;
    let mut batch = Vec::new().into_iter();
    for (i, f) in files.iter().enumerate() {
        check()?;
        if i % BATCH == 0 {
            batch = cached(&files[i..files.len().min(i + BATCH)], cache).into_iter();
        }
        let path = f.path.display();
        let input = match read(&f.path, batch.next().flatten()) {
            Ok(fields) if !fields.is_empty() => fields,
            Ok(_) => {
                warnings.push(format!("{path}: 描画できる物理量がありません。"));
                continue;
            }
            Err(e) => {
                check()?;
                let msg = format!("{e:#}");
                let msg = msg.trim_start_matches(&format!("{path}: ")[..]);
                if msg.starts_with(&path.to_string()) {
                    warnings.push(msg.to_owned())
                } else {
                    warnings.push(format!("{path}: {msg}"))
                }
                continue;
            }
        };
        if let Some(field) = input.iter().find(|s| !s.meta.times.is_empty()) {
            check_dates(&f.path, &field.meta, &mut warnings);
        }
        for mut field in input {
            if f.names.is_empty() || f.names.contains(&field.meta.name) {
                pending.remove(field.meta.name.as_str());
                if let Some(hint) = job.hints.get(&field.meta.name) {
                    if field.meta.units.trim().is_empty()
                        && let Some(units) = &hint.units
                    {
                        field.meta.units = units.clone();
                    }
                    if field.meta.standard_name.trim().is_empty()
                        && let Some(name) = &hint.standard_name
                    {
                        field.meta.standard_name = name.clone();
                    }
                }
                groups.add(field, &mut warnings);
            } else if !pending.is_empty() {
                candidates.insert(field.meta.name);
            }
        }
    }
    let available = candidates.into_iter().collect::<Vec<_>>().join(", ");
    for (name, pattern) in pending {
        warnings.push(format!(
            "{pattern}: 変数 {name} がありません。ほかの候補 {available}"
        ));
    }
    let mut fields = groups.finish();
    if job.patterns.first().is_some_and(|(_, name)| name.is_some()) {
        // 一つのファイル内の並びと独立に、最初に選んだ変数の番号を保つ。
        let mut order = HashMap::new();
        for (i, (_, name)) in job.patterns.iter().enumerate() {
            if let Some(name) = name {
                order.entry(name).or_insert(i);
            }
        }
        fields.sort_by_key(|s| order[&s.meta.name]);
    }
    ensure!(
        !fields.is_empty(),
        "読み取れるデータがありません。\n{}",
        warnings.join("\n")
    );
    let periods = fields
        .iter()
        .map(|s| registry::period(&s.meta, job.period.as_ref()))
        .collect::<Result<_>>()?;
    Ok(Catalog {
        fields,
        periods,
        warnings,
    })
}

/// 値の補間や一部時刻の切り捨てなしに重ねられるかを確認する。
pub fn compatible(a: &Meta, b: &Meta) -> bool {
    a.levels == b.levels && compatible_except_levels(a, b)
}

pub(crate) fn compatible_except_levels(a: &Meta, b: &Meta) -> bool {
    align::same_grid(a, b)
        && a.z_unit == b.z_unit
        && a.z_down == b.z_down
        && a.times == b.times
        && a.calendar == b.calendar
}

fn height_alias(m: &Meta) -> Option<f64> {
    let name = m.name.rsplit('/').next()?.to_ascii_lowercase();
    let digits = name.trim_matches(['u', 'v']).trim_end_matches('m');
    if digits.len() != name.len()
        && let Ok(height) = digits.parse::<u16>()
    {
        return Some(f64::from(height));
    }
    // 単一面で高さが long_name にだけ入るファイルもある。
    static HEIGHT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)(?:^|[ _-])(\d+(?:\.\d+)?)\s*m(?:etres?|eters?)?(?:$|[ _-])")
            .unwrap()
    });
    HEIGHT.captures(&m.long_name)?[1].parse().ok()
}

fn wind_unit(units: &str) -> Option<&'static str> {
    match units
        .to_ascii_lowercase()
        .replace([' ', '*', '^', '·'], "")
        .replace(['−', '⁻'], "-")
        .replace('¹', "1")
        .as_str()
    {
        "m/s" | "ms-1" => Some("m/s"),
        "km/h" | "kmh-1" => Some("km/h"),
        "kt" | "knot" | "knots" => Some("kt"),
        _ => None,
    }
}

/// 鉛直ベクトルの第2成分の向き。ERA5 の omega は気圧速度なので、
/// 負が上昇、一般の w は正が上昇として描画する。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerticalComponent {
    /// 上向き正の鉛直速度 w。
    W,
    /// 気圧速度 omega (Pa/s など)。負が上昇。
    Omega,
}

fn vertical_unit(units: &str) -> bool {
    let key = units
        .to_ascii_lowercase()
        .replace([' ', '*', '^', '·'], "")
        .replace(['−', '⁻'], "-")
        .replace('¹', "1");
    matches!(
        key.as_str(),
        "pa/s" | "pas-1" | "hpa/s" | "hpas-1" | "mb/s" | "mbs-1"
    )
}

/// `m` が鉛直流なら、単位・標準名から w と omega を区別する。
pub fn vertical_component(m: &Meta) -> Option<VerticalComponent> {
    if classify(m) != Kind::Vertical {
        return None;
    }
    if vertical_unit(&m.units) {
        return Some(VerticalComponent::Omega);
    }
    // 変数名 w は気圧速度にも使われる。向きは物理単位で決める。
    wind_unit(&m.units).map(|_| VerticalComponent::W)
}

/// 鉛直断面で使える水平成分と鉛直流の組。
/// 水平成分は `u` または `v`、第2成分は w/omega でなければならない。
pub fn vertical_pair(horizontal: &Meta, vertical: &Meta) -> bool {
    wind_unit(&horizontal.units).is_some()
        && matches!(classify(horizontal), Kind::U | Kind::V)
        && !horizontal.levels.is_empty()
        && vertical_component(vertical).is_some()
        && compatible(horizontal, vertical)
        && horizontal.variant == vertical.variant
        && horizontal.cell_methods == vertical.cell_methods
        && horizontal.durations == vertical.durations
        && horizontal.bounds_time == vertical.bounds_time
        && horizontal.bounds_z == vertical.bounds_z
}

pub fn wind_pair(u: &Meta, v: &Meta) -> bool {
    let Some(speed) = wind_unit(&u.units) else {
        return false;
    };
    compatible(u, v)
        && u.variant == v.variant
        && u.cell_methods == v.cell_methods
        && u.durations == v.durations
        && u.bounds_time == v.bounds_time
        && u.bounds_z == v.bounds_z
        && classify(u) == Kind::U
        && classify(v) == Kind::V
        && height_alias(u) == height_alias(v)
        && Some(speed) == wind_unit(&v.units)
}
