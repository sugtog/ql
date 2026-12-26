//! メニューと短いコマンドから同じ表示条件を組み立てる。
use super::*;
use crate::{projection::Projection, series, units};
use panel::Panel;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Picking {
    Point,
    Area,
}

impl Control {
    pub(super) fn submit_one(&mut self, line: &str) -> Result<Effect> {
        if let Some(shell) = line.strip_prefix('!') {
            let cmd = shell.trim_start();
            ensure!(
                !cmd.is_empty(),
                tr(
                    self.english(),
                    "! の後にシェルコマンドを入力してください",
                    "Enter a shell command after !"
                )
            );
            return Ok(Effect::Shell(cmd.into()));
        }
        let (name, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let rest = rest.trim();
        if name == "plev" {
            return self.submit_one(&format!("lev {rest}"));
        }
        if name == "time"
            && !self.view.varies(Axis::Time)
            && let Some((a, b)) = commands::endpoints(Axis::Time, rest)?
        {
            return self.limit_time(&[a.to_owned(), b.to_owned()]);
        }
        let args = || {
            rest.split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        if matches!(name, "main" | "overlay" | "wind")
            || matches!(name, "add" | "vars" | "convergence" | "divergence" | "curl")
                && !rest.is_empty()
        {
            return self.source_command(name, rest);
        }
        if name == "icon" {
            let mut cfg = self.config.clone();
            cfg.alt_icon = match rest {
                "alt" => true,
                "default" => false,
                _ => anyhow::bail!("icon alt | icon default"),
            };
            cfg.save()?;
            self.config = cfg;
            return Ok(Effect::Idle);
        }
        if name == "buffer" {
            return self.buffer_command(rest);
        }
        if name == "filter" {
            return self.filter_command(rest);
        }
        if name == "grid" {
            return self.grid_command(rest);
        }
        if let Some(op) = self.menu_command(line) {
            return self.perform(op);
        }
        match name {
            "resample" => {
                ensure!(self.can_resample(), "この図では使用できない操作です");
                return self.set_resample(Some(super::resample::parse(rest)?));
            }
            "mean" | "integral" | "gradient" | "analysis" if !rest.is_empty() => {
                return self.analysis_command(line);
            }
            "vector" => return self.vector_command(rest),
            "contour" => return self.contour_command(rest),
            "batch" => return self.batch_command(rest),
            "math" if rest == "reset" => return self.math(&["1".into(), "0".into()]),
            "math" => return self.math(&args()),
            "unit" => return self.unit_values(&args()),
            "ts" if !rest.is_empty() => {
                if let Some(values) = rest.strip_prefix("coords ") {
                    return self.options_command("ts coords", values);
                }
                return self.series_values(&args());
            }
            "save" => return self.save_command(rest),
            "axes" | "region" | "period" | "zoom" | "inspect" | "baseline" | "playback"
            | "range" | "scale" | "center" | "coords"
                if !rest.is_empty() =>
            {
                return self.options_command(name, rest);
            }
            "proj" | "style" | "theme" | "language" | "cmap" | "index" | "codec" => {
                ensure!(
                    self.menu_command(name).is_some(),
                    "この図では使用できない操作です"
                );
                anyhow::bail!(
                    "{}",
                    tr(
                        self.english(),
                        &format!("候補にありません。{name} だけで一覧を開けます"),
                        &format!("Unknown choice. Use {name} to see available options.")
                    )
                );
            }
            _ => {}
        }
        let mut v = self.view.clone();
        commands::apply(&mut v, self.m(), line, self.config.index_base)?;
        if matches!(name, "time" | "lev" | "lon" | "lat") {
            self.move_anchor(&v);
        }
        if v.map() && v.region != self.view.region && v.projection != Projection::PlateCarree {
            self.projection_limits(&v)?;
        }
        self.normalize_range_link(&self.view, &mut v);
        self.view = v;
        Ok(Effect::Draw)
    }
    pub fn unit_menu(&self) -> Panel {
        let en = self.english();
        let mut rows = vec![(
            tr(en, "自動", "Automatic"),
            Operation::SetUnit("auto".into()),
        )];
        let mut choices = units::analysis_choices(self.m(), &self.view).unwrap_or_else(|| {
            rows.push((
                tr(en, "入力ファイルの単位", "File units"),
                Operation::SetUnit("native".into()),
            ));
            units::choices(self.m())
        });
        let mut active = 0;
        if choices.contains(&"W/m²".to_string()) {
            choices.push("interval".into());
        }
        for unit in choices {
            let label = if unit == "interval" {
                tr(en, "換算する時間を指定…", "Set conversion interval…")
            } else {
                units::menu_label(self.m(), &unit, en)
            };
            if self.view.transform.unit.as_ref() == Some(&unit) {
                active = rows.len();
            }
            rows.push((label, Operation::SetUnit(unit)));
        }
        if self.view.transform.unit.as_deref() == Some("native") {
            active = 1;
        }
        let mut p = Panel::list(Menu::Units, &tr(en, "表示単位", "Display units"), rows);
        p.select(active);
        p
    }
    pub fn transform_menu(&self) -> Panel {
        let en = self.english();
        let t = &self.view.transform;
        Panel::form(
            Menu::Transform,
            &tr(en, "定数倍と加算", "Scale and offset"),
            &tr(
                en,
                "単位換算後の値 x に a × x + b を適用",
                "Apply a × x + b after converting units",
            ),
            vec![
                (&tr(en, "倍率 a", "Factor a"), t.factor.to_string()),
                (&tr(en, "加算値 b", "Offset b"), t.offset.to_string()),
            ],
        )
    }
    fn transform(&mut self, t: units::Transform) -> Result<Effect> {
        let mut v = self.view.clone();
        v.transform = t;
        units::validate(self.m(), &v)?;
        if self.view.transform != v.transform {
            // 変換前の数値で指定された境界は、他の演算へ切り替えても再使用しない。
            v.levels = None;
            for color in self.colors.iter_mut().flatten() {
                color.levels = None;
            }
        }
        self.view = v;
        self.panels.clear();
        Ok(Effect::Draw)
    }
    pub fn math(&mut self, values: &[String]) -> Result<Effect> {
        let [a, b] = values else {
            anyhow::bail!("倍率と加算値を数値で指定してください")
        };
        let parse = |s: &str| {
            s.parse::<f64>()
                .context("倍率と加算値を数値で指定してください")
        };
        self.transform(units::Transform {
            factor: parse(a)?,
            offset: parse(b)?,
            ..self.view.transform.clone()
        })
    }
    pub fn unit_values(&mut self, values: &[String]) -> Result<Effect> {
        // 補完やメニューから写した「W m⁻²」も、従来の「W/m2」も同じ単位として読む。
        let name = values.join(" ");
        if values.len() == 1 || units::canonical(&name).is_some() {
            return self.set_unit(&name, None);
        }
        let [unit @ .., secs] = values else {
            anyhow::bail!("unit <unit> [seconds]")
        };
        let n = secs.parse::<f64>().context("秒数を指定してください")?;
        ensure!(n.is_finite() && n > 0., "秒数を指定してください");
        self.set_unit(&unit.join(" "), Some(n))
    }
    pub fn set_unit(&mut self, name: &str, seconds: Option<f64>) -> Result<Effect> {
        if name == "interval" {
            let en = self.english();
            let target = if self.m().units.trim().to_ascii_uppercase().starts_with('J') {
                "W/m²"
            } else {
                "J/m²"
            };
            self.panels.push(Panel::form(
                Menu::Units,
                &tr(en, "積算と平均の換算", "Energy and flux"),
                &tr(
                    en,
                    "値が表す積算・平均時間を指定",
                    "Enter the integration or averaging interval",
                ),
                vec![
                    (&tr(en, "変換先", "Convert to"), units::display(target)),
                    (
                        &tr(en, "秒数", "Seconds"),
                        self.view
                            .transform
                            .seconds
                            .map_or_else(String::new, |s| s.to_string()),
                    ),
                ],
            ));
            return Ok(Effect::Idle);
        }
        self.transform(units::Transform {
            unit: (name != "auto").then(|| units::canonical(name).unwrap_or(name).to_owned()),
            seconds,
            ..self.view.transform.clone()
        })
    }
    pub fn series_menu(&self) -> Panel {
        let en = self.english();
        let mut rows = Vec::new();
        if !self.view.series {
            if self.anchor.is_some() {
                rows.push((
                    tr(en, "照会した地点", "Inspected point"),
                    Operation::InspectSeries,
                ));
            }
            rows.extend([
                (
                    tr(en, "図の上で地点を選ぶ", "Pick a point"),
                    Operation::SeriesPoint,
                ),
                (
                    tr(en, "図の上で範囲を選ぶ", "Average a selection"),
                    Operation::SeriesArea,
                ),
            ]);
        }
        rows.push((
            tr(en, "座標・平均範囲を指定", "Enter coordinates or bounds"),
            Operation::Open(Menu::SeriesForm),
        ));
        Panel::list(Menu::Series, &tr(en, "時系列", "Time series"), rows)
    }
    pub fn series_form(&self) -> Panel {
        let en = self.english();
        let mut fields = vec![
            ("lon", self.field_default(Axis::Lon)),
            ("lat", self.field_default(Axis::Lat)),
        ];
        if self.view.varies(Axis::Z) {
            fields.push(("lev", self.field_default(Axis::Z)));
        }
        Panel::form(
            Menu::SeriesForm,
            &tr(en, "座標・平均範囲", "Coordinates & bounds"),
            &tr(
                en,
                "1点または区間　例  60..150",
                "Point or interval, e.g. 60..150",
            ),
            fields,
        )
    }
    fn series_ready(&self) -> Result<()> {
        ensure!(!self.m().times.is_empty(), "時系列には時刻軸が必要です");
        Ok(())
    }
    pub fn start_picking(&mut self, area: bool) -> Result<Effect> {
        self.series_ready()?;
        self.panels.clear();
        self.picking = Some(if area { Picking::Area } else { Picking::Point });
        let en = self.english();
        self.notice = if area {
            tr(
                en,
                "範囲をドラッグ　Enter で座標入力　Esc で取消",
                "Drag a region · Enter coordinates · Esc to cancel",
            )
        } else {
            tr(
                en,
                "地点をクリック　Enter で座標入力　Esc で取消",
                "Click a point · Enter coordinates · Esc to cancel",
            )
        };
        Ok(Effect::Idle)
    }
    pub fn series_values(&mut self, args: &[String]) -> Result<Effect> {
        self.series_ready()?;
        let fixed = |axis, s: &str| commands::fixed_pick(self.m(), axis, s, self.config.index_base);
        let (args, z) = match args {
            [_, _, z] | [_, _, _, _, z] => (&args[..args.len() - 1], fixed(Axis::Z, z)?),
            _ if self.view.varies(Axis::Z) => (args, fixed(Axis::Z, &self.field_default(Axis::Z))?),
            _ => (args, self.view.pick(Axis::Z)),
        };
        let (lon, lat) = match args {
            [x, y] => (x.clone(), y.clone()),
            [w, e, s, n] => (format!("{w}..{e}"), format!("{s}..{n}")),
            _ => anyhow::bail!("座標を指定してください。例　ts 135 35"),
        };
        let v = series::make(
            &self.view,
            self.m(),
            fixed(Axis::Lon, &lon)?,
            fixed(Axis::Lat, &lat)?,
            z,
        )?;
        self.picking = None;
        self.set_axes(v)
    }
    pub fn series_here(&mut self) -> Result<Effect> {
        let ij = self
            .inspect
            .or(self.anchor)
            .context("値を調べた点を選んでください")?;
        self.series_cells(ij, ij)
    }
    pub fn series_cells(&mut self, a: [usize; 2], b: [usize; 2]) -> Result<Effect> {
        let f = self
            .shown
            .as_ref()
            .filter(|f| f.view == self.view)
            .context("図が表示されてから操作してください")?;
        let v = series::from_cells(f, self.m(), a, b)?;
        self.picking = None;
        self.inspect = None;
        self.notice.clear();
        self.set_axes(v)
    }
}
