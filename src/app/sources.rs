//! 読み取り側の変数一覧から、選んだ変数だけを現在の入力へ追加する。
//! 登録名とファイル内の物理量名が異なるとき、前者は検索に、後者は照合に使う。
use super::*;
use crate::{
    catalog::Inventory,
    color::{Kind, classify},
    view::Mode,
};
use panel::Panel;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Role {
    Plot,
    Main,
    Contour,
    Wind,
    Analysis(Menu),
    Path,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Want {
    pub role: Role,
    pub names: Vec<String>,
}
impl Want {
    pub fn op(role: Role, names: Vec<String>) -> Operation {
        Operation::More(Self { role, names })
    }
    pub fn command(&self) -> Option<String> {
        if self
            .names
            .iter()
            .any(|n| n.is_empty() || n.contains(',') || n.contains(char::is_whitespace))
            || self.role == Role::Contour && self.names == ["off"]
        {
            return None;
        }
        let head = match self.role {
            Role::Plot => "vars",
            Role::Main => "main",
            Role::Contour => "overlay",
            Role::Wind => "wind",
            Role::Analysis(id) => super::analysis::wind_verb(id),
            Role::Path => "add",
        };
        Some(format!(
            "{head} {}",
            if self.names.is_empty() {
                "off".into()
            } else {
                self.names.join(" ")
            }
        ))
    }
}

impl Control {
    fn inventory(&self) -> &[(String, String)] {
        match &self.original.inventory {
            Inventory::Files => &[],
            Inventory::Dataset { vars, .. } => vars,
        }
    }
    pub fn actual<'a>(&'a self, key: &'a str) -> &'a str {
        self.inventory()
            .iter()
            .find(|(k, _)| k == key)
            .map_or(key, |(_, v)| v)
    }
    /// 読み込み前の登録名も候補に含め、風の組は一度の Tab で入力できる。
    pub fn field_completions(&self, line: &str) -> Vec<String> {
        let Some((cmd, arg)) = line.trim_start().split_once(char::is_whitespace) else {
            return vec![];
        };
        if !matches!(cmd, "vars" | "main" | "overlay" | "wind") {
            return vec![];
        }
        let prior = arg
            .rsplit_once(char::is_whitespace)
            .map_or("", |(prefix, _)| prefix)
            .split_whitespace()
            .collect::<Vec<_>>();
        let mut names = vec![];
        if prior.is_empty() {
            if matches!(cmd, "overlay" | "wind") {
                names.push("off".into());
            }
            if cmd != "wind" {
                names.extend(self.original.fields.iter().map(|f| f.name.clone()));
                for (key, name) in self.inventory() {
                    names.push(key.clone());
                    names.push(name.clone());
                }
            }
        }
        if cmd == "wind" || (cmd == "vars" && !prior.is_empty()) {
            let options = if cmd == "wind" {
                self.wind_options()
            } else {
                self.variable_wind_options()
            };
            for (_, op) in options {
                let pair = match op {
                    Operation::Wind(Some(uv)) => {
                        uv.map(|i| self.original.fields[i].name.clone()).to_vec()
                    }
                    Operation::More(want) => want.names,
                    _ => continue,
                };
                let [u, v] = &pair[..] else { continue };
                let first = prior
                    .last()
                    .is_some_and(|s| self.actual(s) == self.actual(u));
                if first {
                    names.push(v.clone());
                } else if prior.is_empty() || cmd == "vars" && prior.len() == 1 {
                    names.push(format!("{u} {v}"));
                }
            }
        }
        names.sort_unstable();
        names.dedup();
        names
    }

    fn missing(&self, key: &str) -> bool {
        let file_name = self.actual(key);
        !self.original.fields.iter().any(|f| f.name == file_name)
    }
    /// 同じ登録名と物理量名の組だけ重複を除く。
    /// 別の登録名なら、同じ物理量を別ファイルから読む候補として残す。
    fn available_variables(&self, vars: &[(String, String)]) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for (key, field) in vars {
            if self.missing(key)
                && !out
                    .iter()
                    .any(|(known_key, known_field)| known_key == key && known_field == field)
            {
                out.push((key.clone(), field.clone()));
            }
        }
        out
    }
    pub fn has_overlay(&self) -> bool {
        self.original.fields.len() > 1 || self.inventory().iter().any(|(key, _)| self.missing(key))
    }
    pub fn initial_variables(&self) -> Panel {
        let Inventory::Dataset { name, .. } = &self.original.inventory else {
            unreachable!()
        };
        let mut panel = Panel::list(
            Menu::Variables,
            &format!(
                "{name}   {}",
                tr(self.english(), "塗り分ける変数", "Variable to fill")
            ),
            vec![],
        );
        if let Inventory::Dataset { vars, .. } = &self.original.inventory {
            for (key, field) in self.available_variables(vars) {
                let label = if key == field {
                    key.clone()
                } else {
                    format!("{field}  ({key})")
                };
                panel.add("", label, "contourf", Want::op(Role::Plot, vec![key]));
            }
        }
        panel.hint = tr(
            self.english(),
            "最初に塗り分ける物理量を1つ選択",
            "Choose one variable to fill first",
        );
        panel.layer_hints(self).required()
    }

    pub fn offer_file(&self, panel: &mut Panel) {
        if matches!(self.original.inventory, Inventory::Files) {
            panel.add(
                "",
                tr(self.english(), "ファイルを追加", "Add a file"),
                "",
                Operation::Open(Menu::AddFile),
            );
        }
    }
    pub fn more_variables(&self, p: &mut Panel, role: Role) {
        let Inventory::Dataset { vars, .. } = &self.original.inventory else {
            return;
        };
        let available = self.available_variables(vars);
        let group = match (self.chosen, self.english()) {
            (false, _) => "",
            (true, false) => "追加で読み込める変数",
            (true, true) => "Available to load",
        };
        let singles = |p: &mut Panel, list: &[(String, String)]| {
            for (key, field) in list {
                let label = if key == field {
                    key.clone()
                } else {
                    format!("{field}  ({key})")
                };
                p.add(
                    group,
                    label,
                    if role == Role::Plot { "contourf" } else { "" },
                    Want::op(role, vec![key.clone()]),
                );
            }
        };
        if role != Role::Plot {
            singles(p, &available);
            return;
        }
        // 風の成分のすぐ後に、組み合わせて選べる行を並べる。
        let pairs = if self.view.series {
            self.variable_pending_winds()
        } else {
            self.pending_winds()
        };
        let split = available
            .iter()
            .rposition(|(k, _)| pairs.iter().any(|pair| pair.contains(k)))
            .map_or(available.len(), |i| i + 1);
        singles(p, &available[..split]);
        for pair in pairs {
            let arrow = format!("({}, {})", self.actual(&pair[0]), self.actual(&pair[1]));
            p.add(
                group,
                arrow.clone(),
                "vector",
                Want::op(Role::Plot, pair.clone()),
            );
            // 読込前は共通の気圧面でよく使う組だけを提示する。
            // 風の高さが明記されている場合は地上量と気圧面を混ぜない。
            if self.original.fields.is_empty() && self.wind_hint(&pair[0]).1.is_none() {
                for (key, var) in available
                    .iter()
                    .filter(|(k, _)| matches!(k.as_str(), "q" | "t" | "z"))
                {
                    p.add(
                        group,
                        format!("{var}   +   {arrow}"),
                        "contourf + vector",
                        Want::op(
                            Role::Plot,
                            vec![key.clone(), pair[0].clone(), pair[1].clone()],
                        ),
                    );
                }
            }
        }
        singles(p, &available[split..]);
    }
    /// メニューの右端には、読込前後で変わらない登録名を出す。重複名は行番号で選ぶ。
    pub fn layer_hint(&self, op: &Operation) -> Option<String> {
        use Operation::*;
        let (role, indices) = match op {
            Choose(v) => (Role::Plot, v.layers()),
            Main(i) => (Role::Main, vec![*i]),
            Contour(i) => (Role::Contour, i.iter().copied().collect()),
            Wind(pair) => (Role::Wind, pair.iter().flatten().copied().collect()),
            AnalyzeWind(id, pair) => (Role::Analysis(*id), pair.to_vec()),
            _ => return None,
        };
        let mut names = Vec::new();
        for i in indices {
            let field = &self.original.fields[i].name;
            if self
                .original
                .fields
                .iter()
                .filter(|m| m.name == *field)
                .count()
                != 1
            {
                return None;
            }
            let key = self
                .inventory()
                .iter()
                .find(|(_, n)| n == field)
                .map_or(field, |(k, _)| k);
            if self.actual(key) != field {
                return None;
            }
            names.push(key.clone());
        }
        Want { role, names }.command()
    }

    /// 登録名で検索し、ファイル内の名前も一意なときは同じ選択に解決する。
    fn registered_key(&self, name: &str) -> Result<String> {
        if self.inventory().iter().any(|(k, _)| k == name) {
            return Ok(name.into());
        }
        let mut matches = self.inventory().iter().filter(|(_, n)| n == name);
        let key = matches.next().map_or(name, |(k, _)| k);
        ensure!(
            matches.next().is_none(),
            "同名の候補が複数あります。vars で選択してください"
        );
        Ok(key.into())
    }

    /// 未読の風は登録名と実名から候補を作る。実際の単位・座標・風向は読込後に照合する。
    fn wind_hint(&self, key: &str) -> (Kind, Option<u16>) {
        let name = self.actual(key);
        let kind = if let Some(m) = self.original.fields.iter().find(|m| m.name == name) {
            classify(m)
        } else {
            [name, key]
                .into_iter()
                .map(|s| {
                    classify(&crate::model::Meta {
                        name: s.into(),
                        ..Default::default()
                    })
                })
                .find(|&k| k != Kind::Other)
                .unwrap_or(Kind::Other)
        };
        let height = [name, key].into_iter().find_map(|s| {
            let s = s.rsplit('/').next()?.to_ascii_lowercase();
            let digits = s.trim_matches(['u', 'v']).trim_end_matches('m');
            (digits.len() != s.len())
                .then(|| digits.parse().ok())
                .flatten()
        });
        (kind, height)
    }

    pub(super) fn wind_pair_hint(&self) -> String {
        match self.view.wind_kinds() {
            Some([Kind::U, Kind::Vertical]) => tr(
                self.english(),
                "東西風 u と鉛直流 w または ω を選んでください",
                "Choose eastward wind u and vertical velocity w or ω",
            ),
            Some([Kind::V, Kind::Vertical]) => tr(
                self.english(),
                "南北風 v と鉛直流 w または ω を選んでください",
                "Choose northward wind v and vertical velocity w or ω",
            ),
            _ => tr(
                self.english(),
                "対応する水平風の組を選んでください",
                "Choose a matching pair of horizontal wind components",
            ),
        }
    }

    pub(super) fn pending_winds_for(&self, view: &View) -> Vec<Vec<String>> {
        let Some(kinds) = view.wind_kinds() else {
            return Vec::new();
        };
        let mut components = Vec::new();
        for (key, name) in self.inventory() {
            let (kind, height) = self.wind_hint(key);
            if kinds.contains(&kind) && !components.iter().any(|&(_, n, _, _)| n == name) {
                components.push((key, name, kind, height));
            }
        }
        let mut pairs = vec![];
        for &(u, _, kind, height) in &components {
            if kind != kinds[0] {
                continue;
            }
            for &(v, _, dir, h) in &components {
                if dir == kinds[1] && height == h && (self.missing(u) || self.missing(v)) {
                    pairs.push(vec![u.clone(), v.clone()]);
                }
            }
        }
        pairs
    }

    pub fn pending_winds(&self) -> Vec<Vec<String>> {
        self.pending_winds_for(&self.view)
    }

    fn variable_pending_winds(&self) -> Vec<Vec<String>> {
        let view = self.variable_wind_view();
        self.pending_winds_for(&view)
    }

    pub fn source_command(&mut self, name: &str, arg: &str) -> Result<Effect> {
        if name == "add" {
            ensure!(
                matches!(self.original.inventory, Inventory::Files),
                "パスを指定して開いた図で add を使えます"
            );
            let path = arg.trim();
            let path = ['"', '\'']
                .into_iter()
                .find_map(|q| path.strip_prefix(q)?.strip_suffix(q))
                .unwrap_or(path);
            ensure!(!path.is_empty(), "add FILE");
            return Ok(Effect::Extend(Want {
                role: Role::Path,
                names: vec![path.to_string()],
            }));
        }
        let op = self.variable_op(name, arg)?;
        match op {
            Operation::More(request) => Ok(Effect::Extend(request)),
            Operation::Open(menu) => {
                self.open(Menu::Build);
                self.open(menu);
                Ok(Effect::Idle)
            }
            _ => self.perform(op),
        }
    }

    pub fn variable_op(&self, name: &str, arg: &str) -> Result<Operation> {
        let (role, menu) = match name {
            "main" => (Role::Main, Menu::MainVar),
            "overlay" => (Role::Contour, Menu::ContourVar),
            "wind" => (Role::Wind, Menu::WindVar),
            "convergence" => (Role::Analysis(Menu::Convergence), Menu::Convergence),
            "divergence" => (Role::Analysis(Menu::Divergence), Menu::Divergence),
            "curl" => (Role::Analysis(Menu::Curl), Menu::Curl),
            _ => (Role::Plot, Menu::Variables),
        };
        let off = matches!(role, Role::Contour | Role::Wind) && arg == "off";
        if arg.is_empty() {
            self.check_role(role)?;
            if role == Role::Contour && !self.has_overlay()
                || role == Role::Wind && self.wind_options().is_empty()
            {
                anyhow::bail!(if matches!(self.original.inventory, Inventory::Files) {
                    "重ねる変数がありません。add でファイルを追加してください"
                } else {
                    "対応する変数がありません。vars で一覧を確認してください"
                });
            }
            return Ok(Operation::Open(menu));
        }
        let names = if off {
            vec![]
        } else {
            let names = arg
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|x| !x.is_empty())
                .map(|x| self.registered_key(x))
                .collect::<Result<Vec<_>>>()?;
            ensure!(!names.is_empty(), "変数名を指定してください");
            names
        };
        self.selection(Want { role, names })
    }

    fn check_role(&self, role: Role) -> Result<()> {
        if matches!(role, Role::Plot | Role::Analysis(_)) {
            return Ok(());
        }
        let view = if self.editing_layer() {
            &self.draft
        } else {
            &self.view
        };
        ensure!(!view.series, "時系列では重ね描きできません");
        ensure!(
            role != Role::Wind || view.wind_kinds().is_some(),
            "風のベクトルは地図または鉛直断面で表示できます"
        );
        ensure!(
            role != Role::Contour || view.mode != Mode::Lines,
            "等値線を重ねるには主変数を塗り分けにしてください"
        );
        Ok(())
    }

    /// 値が分かっている条件はデータを要求する前に確認する。
    pub(super) fn selection(&self, want: Want) -> Result<Operation> {
        let keys = &want.names;
        match want.role {
            Role::Plot => ensure!(
                (1..=3).contains(&keys.len()),
                "vars t / vars u v / vars q u v"
            ),
            Role::Wind => ensure!(matches!(keys.len(), 0 | 2), "wind u v / wind off"),
            Role::Analysis(id) => {
                ensure!(keys.len() == 2, "{} u v", super::analysis::wind_verb(id))
            }
            Role::Main => ensure!(keys.len() == 1, "main z"),
            Role::Contour => ensure!(keys.len() <= 1, "overlay q / overlay off"),
            Role::Path => return Ok(Operation::More(want)),
        }
        if !keys.is_empty() {
            self.check_role(want.role)?;
        }
        let mut ids = vec![];
        for (n, key) in keys.iter().enumerate() {
            let name = self.actual(key);
            ensure!(
                !keys[..n].iter().any(|k| self.actual(k) == name),
                "同じ変数を重複して指定できません"
            );
            let mut matches = self
                .original
                .fields
                .iter()
                .enumerate()
                .filter(|(_, f)| f.name == name);
            if let Some((i, _)) = matches.next() {
                ensure!(
                    matches.next().is_none(),
                    "同名の候補が複数あります。vars で選択してください"
                );
                ids.push(i);
            } else {
                ensure!(
                    self.inventory().iter().any(|(k, _)| k == key),
                    "変数 {key} がありません。vars で一覧を確認してください"
                );
            }
        }
        if ids.len() != keys.len() {
            if keys.len() >= 2 {
                let (u, a) = self.wind_hint(&keys[keys.len() - 2]);
                let (v, b) = self.wind_hint(&keys[keys.len() - 1]);
                let wind_view = match want.role {
                    Role::Analysis(_) => View::default(),
                    Role::Plot => self.variable_wind_view(),
                    _ => self.view.clone(),
                };
                ensure!(
                    wind_view
                        .wind_kinds()
                        .is_some_and(|[x, y]| (u == x || u == Kind::Other)
                            && (v == y || v == Kind::Other)
                            && (a == b || u == Kind::Other || v == Kind::Other)),
                    self.wind_pair_hint()
                );
            }
            return Ok(Operation::More(want));
        }
        Ok(match want.role {
            Role::Plot => {
                let view = self
                    .options()
                    .into_iter()
                    .find(|(_, v)| v.layers() == ids)
                    .context("vars で変数名と組み合わせを確認してください")?
                    .1;
                Operation::Choose(Box::new(view))
            }
            Role::Main => Operation::Main(ids[0]),
            Role::Contour => Operation::Contour(ids.first().copied()),
            Role::Wind => Operation::Wind(ids.first().map(|&u| [u, ids[1]])),
            Role::Analysis(id) => Operation::AnalyzeWind(id, [ids[0], ids[1]]),
            Role::Path => unreachable!(),
        })
    }

    pub fn request_vars(&mut self, want: Want) -> Result<Effect> {
        match self.selection(want)? {
            Operation::More(request) => Ok(Effect::Extend(request)),
            op => self.perform(op),
        }
    }

    fn use_variables(&mut self, want: Want) -> Result<Effect> {
        let op = self.selection(want)?;
        ensure!(!matches!(op, Operation::More(_)), "変数が見つかりません");
        self.perform(op)
    }

    fn present_file(&mut self, first: usize) -> Result<Effect> {
        let editing = self.panels.iter().any(|p| p.id == Menu::Build);
        self.panels.clear();
        if !self.chosen || self.view.series {
            self.open(Menu::Variables);
            if !editing {
                return Ok(Effect::Idle);
            }
        }
        if !editing {
            self.draft = self.view.clone();
        }
        match &self.original.fields[first..] {
            [one]
                if self.draft.mode != Mode::Lines
                    && self.draft.overlay.is_none()
                    && crate::catalog::compatible(&self.original.fields[self.draft.var], one) =>
            {
                self.draft.overlay = Some(first);
            }
            [a, b]
                if self.draft.map()
                    && self.draft.wind.is_none()
                    && (self.view.wind_pair(a, b) || self.view.wind_pair(b, a)) =>
            {
                self.draft.wind = Some(if self.view.wind_pair(a, b) {
                    [first, first + 1]
                } else {
                    [first + 1, first]
                });
            }
            _ => {
                let mut build = self.menu(Menu::Build);
                build.select_footer();
                self.panels.push(build);
                return Ok(Effect::Idle);
            }
        }
        if editing {
            let mut build = self.menu(Menu::Build);
            build.select_footer();
            self.panels.push(build);
            Ok(Effect::Idle)
        } else {
            self.perform(Operation::Accept(false))
        }
    }
}

impl App {
    pub fn extend_source(&mut self, want: Want) -> Result<()> {
        let additions = want
            .names
            .iter()
            .filter(|key| want.role == Role::Path || self.c.missing(key))
            .cloned()
            .collect();
        self.adding = Some(want);
        self.start_task(extra::Task::Open, Request::Extend(self.id + 1, additions))
    }
    pub fn extended(&mut self, info: Arc<Description>, want: Want) -> Result<()> {
        let old = self.c.original.fields.len();
        if old == 0 {
            return self.switch_source(info, Some(want));
        }
        self.task = None;
        self.busy = false;
        self.progress = None;
        self.c.notice.clear();
        self.screen.dirty = true;
        self.c.original = info;
        self.c.attach_available();
        self.cache = Cache::default();
        let outcome = if want.role == Role::Path {
            self.c.present_file(old)
        } else {
            self.c.use_variables(want)
        };
        self.handle(outcome)?;
        if !self.c.original.warnings.is_empty() {
            self.c.notice =
                control::diagnostic(self.c.english(), &self.c.original.warnings.join("  "));
        }
        Ok(())
    }
}

impl Control {
    /// 履歴の時刻・気圧面の部分集合を保ったまま、後から追加した入力を選択可能にする。
    pub fn attach_available(&mut self) {
        if self.info.fields.len() >= self.original.fields.len() {
            return;
        }
        if self.view.shared.is_empty()
            && self.view.time_limits.is_none()
            && self.view.resample.is_none()
        {
            self.info = self.original.clone();
        } else {
            let mut info = (*self.original).clone();
            for i in self.view.coordinates() {
                info.fields[i] = self.info.fields[i].clone();
            }
            self.info = Arc::new(info);
        }
    }
}
