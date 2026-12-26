//! データ側の data.toml。登録しなくてもパスを直接指定できる。
use super::{Hint, Inventory, Job, Meta};
mod reference;
use crate::config::config_dir;
use crate::time::Stamp;
use anyhow::{Context, Result, ensure};
pub use reference::open_reference;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    env, fs,
    ops::Range,
    path::{Path, PathBuf},
};

type Roots = BTreeMap<String, BTreeMap<String, String>>;

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Config {
    hosts: Roots,
    datasets: BTreeMap<String, Dataset>,
    /// kochi の [ホスト名] テーブルを明示したときだけ読む。
    kochi: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Dataset {
    root: String,
    pattern: String,
    period: Option<[String; 2]>,
    #[serde(default)]
    variables: BTreeMap<String, String>,
    #[serde(default)]
    names: Vec<String>,
    #[serde(default)]
    climate: bool,
    #[serde(default)]
    units: BTreeMap<String, String>,
    #[serde(default)]
    standard_names: BTreeMap<String, String>,
}

fn home(s: &str) -> Result<PathBuf> {
    if s == "~" || s.starts_with("~/") {
        let dir = PathBuf::from(env::var_os("HOME").context("HOME が未設定です。")?);
        return Ok(dir.join(s.strip_prefix("~/").unwrap_or("")));
    }
    Ok(PathBuf::from(s))
}

fn location() -> Result<PathBuf> {
    if let Some(path) = env::var_os("VILOKA_DATA_CONFIG") {
        return Ok(path.into());
    }
    Ok(config_dir()
        .context("HOME または XDG_CONFIG_HOME を指定してください。")?
        .join("data.toml"))
}

fn read<T: serde::de::DeserializeOwned>(p: &Path) -> Result<T> {
    let text =
        fs::read_to_string(p).with_context(|| format!("設定を読めません。{}", p.display()))?;
    toml::from_str(&text).with_context(|| format!("設定の書式を確認してください。{}", p.display()))
}

fn host() -> Result<String> {
    let mut buf = [0u8; 256];
    // gethostname は渡したバッファの長さを超えて書き込まない。
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    ensure!(
        rc == 0,
        "ホスト名を取得できません。{}",
        std::io::Error::last_os_error()
    );
    let end = buf
        .iter()
        .position(|b| *b == 0 || *b == b'.')
        .context("ホスト名が長すぎます。")?;
    Ok(std::str::from_utf8(&buf[..end])?.into())
}

pub fn registered() -> Result<Vec<String>> {
    let p = location()?;
    if !p.try_exists()? {
        return Ok(vec![]);
    }
    Ok(read::<Config>(&p)?.datasets.into_keys().collect())
}

pub(super) fn selection(
    name: &str,
    keys: &[String],
    check: &dyn Fn() -> Result<()>,
) -> Result<(Job, Inventory)> {
    let path = location()?;
    let cfg: Config = read(&path)?;
    cfg.selection(&host()?, name, keys, check)
        .with_context(|| format!("{} の datasets.{name}", path.display()))
}

/// データセットを選んでから呼ぶ。起動時に全アーカイブを探索しない。
pub fn registered_vars(name: &str) -> Result<Vec<String>> {
    let path = location()?;
    let cfg: Config = read(&path)?;
    cfg.candidates(&host()?, name, &|| Ok(()))
        .with_context(|| format!("{} の datasets.{name}", path.display()))
}

impl Config {
    fn selection(
        &self,
        host: &str,
        name: &str,
        keys: &[String],
        check: &dyn Fn() -> Result<()>,
    ) -> Result<(Job, Inventory)> {
        let job = self.resolve(host, name, keys)?;
        let d = self.entry(name)?;
        // 複数変数を収めたファイルを開く場合、候補もその読み取りで得る。
        if !keys.is_empty()
            && d.names.is_empty()
            && d.variables.is_empty()
            && !d.pattern.contains("{var}")
        {
            return Ok((
                job,
                Inventory::Dataset {
                    name: name.to_owned(),
                    vars: vec![],
                },
            ));
        }
        let mut names = self.candidates(host, name, check)?;
        for key in keys {
            if !names.contains(key) {
                names.push(key.clone());
            }
        }
        ensure!(
            !names.is_empty(),
            "{name} の変数が見つかりません。data.toml の names または variables を確認してください"
        );
        let vars = names
            .into_iter()
            .map(|key| {
                let actual = d.variables.get(&key).unwrap_or(&key).clone();
                (key, actual)
            })
            .collect();
        Ok((
            job,
            Inventory::Dataset {
                name: name.to_owned(),
                vars,
            },
        ))
    }

    fn candidates(
        &self,
        host: &str,
        name: &str,
        check: &dyn Fn() -> Result<()>,
    ) -> Result<Vec<String>> {
        let d = self.entry(name)?;
        let mut names = d.names.clone();
        names.extend(d.variables.keys().cloned());
        if names.is_empty() {
            let root = self.root(host, d)?;
            if let Some((prefix, tail)) = d.pattern.split_once("{var}") {
                names = discover(&root, prefix, tail, check)?;
            } else {
                let pattern = root.join(&d.pattern);
                if let Some(item) = super::glob(&pattern.to_string_lossy())?.next() {
                    names.extend(
                        crate::open_checked(&item?, check)?
                            .into_iter()
                            .map(|s| s.meta.name),
                    );
                }
            }
        }
        names.sort();
        names.dedup();
        Ok(names)
    }

    fn entry(&self, name: &str) -> Result<&Dataset> {
        self.datasets
            .get(name)
            .with_context(|| format!("未登録のデータセットです。{name}"))
    }

    fn root(&self, host: &str, d: &Dataset) -> Result<PathBuf> {
        let root = if d.root.starts_with(['/', '~']) {
            home(&d.root)?
        } else if let Some(dir) = self.hosts.get(host).and_then(|r| r.get(&d.root)) {
            home(dir)?
        } else if let Some(kochi) = &self.kochi {
            let roots: Roots = read(&home(kochi)?)?;
            home(
                roots
                    .get(host)
                    .and_then(|r| r.get(&d.root))
                    .with_context(|| format!("{kochi} の [{host}] に {} がありません。", d.root))?,
            )?
        } else {
            anyhow::bail!("[hosts.{host}] に {} がありません。", d.root);
        };
        ensure!(
            root.is_absolute(),
            "保存場所は絶対パスか ~/ から指定してください。{}",
            root.display()
        );
        ensure!(
            !d.pattern.is_empty() && Path::new(&d.pattern).is_relative(),
            "pattern は root からの相対パスを指定してください。"
        );
        Ok(root)
    }
    fn resolve(&self, host: &str, name: &str, vars: &[String]) -> Result<Job> {
        let d = self.entry(name)?;
        let root = self.root(host, d)?;
        let mut patterns = vec![];
        let mut hints = BTreeMap::new();
        for v in vars {
            let name = d.variables.get(v).unwrap_or(v);
            ensure!(!name.is_empty(), "変数 {v} の対応先が空です。");
            let hint = Hint {
                units: d.units.get(v).cloned(),
                standard_name: d.standard_names.get(v).cloned(),
            };
            if let Some(prev) = hints.insert(name.clone(), hint.clone()) {
                ensure!(
                    prev == hint,
                    "変数 {name} には異なる補足属性が指定されています。"
                );
            }
            let pattern = root.join(d.pattern.replace("{var}", v));
            patterns.push((pattern.to_string_lossy().into_owned(), Some(name.clone())));
        }
        Ok(Job {
            patterns,
            period: d.period.clone(),
            hints,
        })
    }
}

// {var} を含む最初の階層で絞り込む。年月の全階層まで展開しない。
fn discover(
    root: &Path,
    prefix: &str,
    tail: &str,
    check: &dyn Fn() -> Result<()>,
) -> Result<Vec<String>> {
    let (parent, head) = prefix.rsplit_once('/').unwrap_or(("", prefix));
    let (end, child) = tail
        .split_once('/')
        .map_or((tail, None), |(a, b)| (a, Some(b)));
    let left = glob::Pattern::new(head)?;
    let suffix = end.replace("{var}", "*");
    let right = glob::Pattern::new(&suffix)?;
    let component = format!(
        "{}*{}",
        head.trim_end_matches('*'),
        suffix.trim_start_matches('*')
    );
    let pattern = root.join(parent).join(component);
    let mut names = Vec::new();
    let mut checked = BTreeMap::<String, Vec<String>>::new();
    for item in super::glob(&pattern.to_string_lossy())? {
        check()?;
        let p = item?;
        if !matches_kind(&p, child.is_some()) {
            continue;
        }
        let Some(s) = p.file_name().and_then(|v| v.to_str()) else {
            continue;
        };
        let boundaries = || {
            s.char_indices()
                .map(|(i, _)| i)
                .chain(std::iter::once(s.len()))
        };
        let mut choices = Vec::new();
        for i in boundaries().filter(|&i| left.matches(&s[..i])) {
            for j in boundaries().filter(|&j| i < j && right.matches(&s[j..])) {
                let key = &s[i..j];
                // 実在する名前の一部を glob や変数リストとして再解釈しない。
                if key.contains(['*', '?', '[', ']', '{', '}', ','])
                    || key.starts_with('-')
                    || key == ".."
                {
                    continue;
                }
                if end.contains("{var}")
                    && !glob::Pattern::new(&end.replace("{var}", key))?.matches(&s[j..])
                {
                    continue;
                }
                choices.push(key);
            }
        }
        if let Some(child) = child {
            for key in choices {
                if has_child(&p, child, key, check)? {
                    names.push(key.to_owned());
                }
            }
        } else if let [key] = choices.as_slice() {
            names.push((*key).to_owned());
        } else if !choices.is_empty() {
            // era5_t_202501_6hr.nc では t と t_202501 が候補になる。
            // 数字だけ異なる同じ命名規則なら、照合済みの変数名を再利用する。
            let mask = s.replace(|c: char| c.is_ascii_digit(), "#");
            let known = checked.entry(mask).or_default();
            if known.iter().any(|k| choices.contains(&k.as_str())) {
                continue;
            }
            // 別の変数に壊れたファイルがあっても、候補の検索は続ける。
            let Ok(fields) = crate::open_checked(&p, check) else {
                check()?;
                continue;
            };
            for field in fields {
                if choices.contains(&field.meta.name.as_str()) {
                    known.push(field.meta.name.clone());
                    names.push(field.meta.name);
                }
            }
        }
    }
    Ok(names)
}

fn matches_kind(path: &Path, directory: bool) -> bool {
    if directory {
        path.is_dir()
    } else {
        path.is_file()
    }
}

// 直下のファイルまたは次のディレクトリが1件見つかれば十分。
fn has_child(dir: &Path, child: &str, key: &str, check: &dyn Fn() -> Result<()>) -> Result<bool> {
    // **/ は 0 階層にも一致する。直下のファイルを見落とさない。
    let rest = child.trim_start_matches("**/");
    let (name, is_dir) = rest
        .split_once('/')
        .map_or((rest, false), |(a, _)| (a, true));
    let pat = glob::Pattern::new(&name.replace("{var}", key))?;
    for item in fs::read_dir(dir)? {
        check()?;
        let entry = item?;
        let file = entry.file_name();
        if (pat.matches_path_with(Path::new(&file), super::glob_options())
            && matches_kind(&entry.path(), is_dir))
            || (child != rest
                && !file.as_encoded_bytes().starts_with(b".")
                && entry.path().is_dir())
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn period(meta: &Meta, bounds: Option<&[String; 2]>) -> Result<Range<usize>> {
    let Some([start, end]) = bounds else {
        return Ok(0..meta.nt());
    };
    ensure!(
        !meta.times.is_empty(),
        "{} には期間を指定できる時刻軸がありません。",
        meta.name
    );
    let from = Stamp::parse(start, meta.calendar)?;
    let mut until = Stamp::parse(end, meta.calendar)?;
    let date = end.trim().trim_end_matches(['Z', 'z']);
    if (date.len() == 8 && date.bytes().all(|c| c.is_ascii_digit()))
        || (date
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '-' | '/'))
            && date.matches(['-', '/']).count() == 2)
    {
        until.hour = 23;
        until.minute = 59;
        until.second = 59;
    }
    let times = &meta.times;
    let i = times.partition_point(|&t| t < from);
    let j = times.partition_point(|&t| t <= until);
    ensure!(
        i < j,
        "{} の指定期間 {start} 〜 {end} に対応するデータがありません。収録期間 {} 〜 {}",
        meta.name,
        times[0],
        times[times.len() - 1]
    );
    Ok(i..j)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::load;
    use crate::model::{Plane, Reader, Source};
    use tempfile::tempdir;

    struct NeverRead;
    impl Reader for NeverRead {
        fn read(&mut self, _: usize, _: usize) -> Result<Plane> {
            panic!("registration must not read any values")
        }
    }

    #[test]
    fn discover_names_without_reading_values() -> Result<()> {
        let d = tempdir()?;
        for name in ["t", "v", "u", "water_vapor"] {
            fs::create_dir(d.path().join(name))?;
            fs::write(d.path().join(name).join(format!("{name}_202501.nc")), [])?;
            fs::write(d.path().join(format!("era5_{name}_202501.nc")), [])?;
            fs::write(d.path().join(format!("{name}_{name}_202501.nc")), [])?;
        }
        fs::create_dir(d.path().join("metadata"))?;
        fs::write(d.path().join("metadata/units.txt"), [])?;
        fs::create_dir(d.path().join("[old"))?;
        let cfg: Config = toml::from_str(&format!(
            r#"
        [hosts.host]
        era5="{}"
        [datasets.daily]
        root="era5"
        pattern="{{var}}/{{var}}_??????.nc"
        [datasets.recursive]
        root="era5"
        pattern="{{var}}/**/{{var}}_??????.nc"
        [datasets.single]
        root="era5"
        pattern="era5_{{var}}_??????.nc"
        [datasets.repeated]
        root="era5"
        pattern="{{var}}_{{var}}_??????.nc"
        [datasets.known]
        root="era5"
        pattern="*.nc"
        names=["q"]
        variables.rain="precipitation"
        "#,
            d.path().display()
        ))?;
        for dataset in ["daily", "recursive", "single", "repeated"] {
            assert_eq!(
                cfg.candidates("host", dataset, &|| Ok(()))?,
                ["t", "u", "v", "water_vapor"]
            );
        }
        let (job, inventory) = cfg.selection("host", "known", &[], &|| Ok(()))?;
        assert!(job.patterns.is_empty());
        assert_eq!(
            inventory,
            Inventory::Dataset {
                name: "known".into(),
                vars: vec![
                    ("q".into(), "q".into()),
                    ("rain".into(), "precipitation".into())
                ],
            }
        );
        Ok(())
    }

    #[test]
    fn wildcard_keeps_date_and_product_suffix_out_of_the_variable() -> Result<()> {
        let d = tempdir()?;
        fs::write(d.path().join("era5_broken_202412_6hr.nc"), [])?;
        fs::copy(
            "tests/data/temp_day.nc",
            d.path().join("era5_t_202412_6hr.nc"),
        )?;
        // 同じ命名規則が続いても全ファイルのヘッダーを読まない。
        fs::write(d.path().join("era5_t_202501_6hr.nc"), [])?;
        let cfg: Config = toml::from_str(&format!(
            r#"[datasets.test]
            root="{}"
            pattern="era5_{{var}}_*.nc"
            "#,
            d.path().display()
        ))?;
        assert_eq!(cfg.candidates("host", "test", &|| Ok(()))?, ["t"]);
        Ok(())
    }

    #[test]
    fn period_end_is_inclusive_and_archive_remains_available() -> Result<()> {
        let dir = tempdir()?;
        fs::write(dir.path().join("all.nc"), [])?;
        let cfg: Config = toml::from_str(&format!(
            r#"
            [hosts.host]
            data="{}"
            [datasets.test]
            root="data"
            pattern="*.nc"
            period=["2021-12-31", "2022-01-01"]
            variables.rain="precipitation"
            units.rain="mm/h"
            standard_names.rain="precipitation_flux"
        "#,
            dir.path().display()
        ))?;
        assert!(cfg.resolve("wrong", "test", &["rain".into()]).is_err());
        let job = cfg.resolve("host", "test", &["rain".into()])?;
        let dates = [
            "2021-12-30",
            "2021-12-31",
            "2022/1/1 11:00Z",
            "2022-01-01T23:59:59Z",
            "2022-01-02",
        ];
        let times = dates
            .iter()
            .map(|s| Stamp::parse(s, Default::default()))
            .collect::<Result<Vec<_>>>()?;
        let c = load(job, |path| {
            Ok(["precipitation", "t"]
                .map(|name| Source {
                    meta: Meta {
                        name: name.to_owned(),
                        times: times.clone().into(),
                        ..Meta::default()
                    },
                    paths: vec![path.into()],
                    reader: Box::new(NeverRead),
                })
                .into())
        })?;
        assert_eq!(c.fields.len(), 1);
        assert_eq!(c.fields[0].meta.name, "precipitation");
        let meta = &c.fields[0].meta;
        assert_eq!(meta.units, "mm/h");
        assert_eq!(meta.standard_name, "precipitation_flux");
        assert_eq!(meta.nt(), 5);
        assert_eq!(c.periods[0], 1..4);
        assert_eq!(period(meta, None)?, 0..5);
        assert_eq!(
            period(meta, Some(&["2021-12-31".into(), "2022/1/1 11:00Z".into()]))?,
            1..3
        );
        assert!(period(meta, Some(&["2022-01-10".into(), "2022-01-20".into()])).is_err());
        assert!(period(meta, Some(&["2022-01-02".into(), "2021-12-31".into()])).is_err());
        Ok(())
    }

    #[test]
    fn kochi_roots_are_opt_in_and_do_not_select_another_host() -> Result<()> {
        let d = tempdir()?;
        let p = d.path().join("hosts.toml");
        fs::write(&p, "[host]\nreanalysis = '/data/era5'\n")?;
        let cfg: Config = toml::from_str(&format!(
            r#"
         kochi = "{}"
         [datasets.six]
         root="reanalysis"
         pattern="{{var}}/{{var}}_??????.nc"
         "#,
            p.display()
        ))?;
        assert!(cfg.resolve("other", "six", &["u".into()]).is_err());
        let job = cfg.resolve("host", "six", &["u".into(), "v".into()])?;
        assert_eq!(
            job.patterns[1],
            ("/data/era5/v/v_??????.nc".into(), Some("v".into()))
        );
        Ok(())
    }
}
