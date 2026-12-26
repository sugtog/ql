//! 画面を開いてからも、集計・等値線の完了を待たずに次の指示を受ける。
use super::*;
use crate::{
    render::{rgb, screen_image},
    text::Fonts,
    theme::theme,
};
use cairo::{Context, ImageSurface, ImageSurfaceDataOwned};
use crossbeam_channel::{Receiver, Sender, unbounded};

mod replay;
#[cfg(test)]
mod tests;

#[derive(Clone)]
pub(super) struct Painting {
    pub dark: bool,
    pub frame: Arc<Frame>,
    pub info: Arc<Description>,
    pub layout: Layout,
    pub image: Arc<ImageSurfaceDataOwned>,
    pub size: Size,
    pub duration: Duration,
}
pub(super) struct Job {
    pub id: u64,
    pub paced: bool,
    pub dark: bool,
    pub frame: Arc<Frame>,
    pub info: Arc<Description>,
    pub size: Size,
}
pub(super) struct Painter {
    pub tx: Sender<Job>,
    pub redraw: Sender<Job>,
    pub rx: Receiver<(Option<u64>, Result<Painting>)>,
    ahead: Sender<Job>,
    pub initial: Sender<(View, Size, bool)>,
}
impl Painter {
    pub fn warm(&self, job: Job) {
        // 先読みの滞留で入力を遅らせない。
        let _ = self.ahead.try_send(job);
    }
    pub fn start() -> Self {
        crate::runtime::pool();
        let (tx, jobs) = unbounded::<Job>();
        let (redraw, changes) = unbounded::<Job>();
        let (results, rx) = unbounded();
        let (ahead, speculative) = crossbeam_channel::bounded(2);
        let (initial, prepare) = crossbeam_channel::bounded(1);
        std::thread::spawn(move || {
            crate::runtime::interactive(true);
            let mut renderer = Renderer::new().ok();
            let mut replay = replay::Replay::default();
            loop {
                // 画面要求が常に先。リサイズ途中で不要になった画面は計算しない。
                let (job, mut warm, refresh) = crossbeam_channel::select_biased! {
                    recv(jobs) -> job => (job, false, false),
                    recv(changes) -> job => (job, false, true),
                    recv(speculative) -> job => (job, true, false),
                    recv(prepare) -> input => {
                        let Ok((view,size,dark)) = input else { break };
                        if let Some(r) = &mut renderer {
                            let _ = r.prepare_map(&view,size,dark);
                        }
                        continue;
                    },
                };
                let Ok(mut job) = job else { break };
                // 表示中の図の配色変更で、次の時刻の描画を捨てない。
                let queue = if refresh { &changes } else { &jobs };
                for latest in queue.try_iter() {
                    job = latest;
                    warm = false;
                }
                if warm && replay.waiting(&job) {
                    continue;
                }
                let id = (!refresh).then_some(job.id);
                let start = Instant::now();
                let mut fresh = false;
                let result = (|| {
                    let (image, layout) = if let Some(item) = replay.get(&job, &mut fresh)? {
                        item
                    } else {
                        if renderer.is_none() {
                            renderer = Some(Renderer::new()?)
                        }
                        let renderer = renderer.as_mut().unwrap();
                        renderer.set_dark(job.dark);
                        let (surface, layout) =
                            renderer.raster(&job.frame, &job.info.fields, job.size, false)?;
                        // 短時間で描き直せる図は圧縮・展開の方が CPU を消費する。
                        // 次のコマは非圧縮で用意し、重い描画だけ再生用にも残す。
                        fresh = start.elapsed() >= Duration::from_millis(6);
                        (Arc::new(surface.take_data()?), layout)
                    };
                    Ok(Painting {
                        dark: job.dark,
                        frame: job.frame,
                        info: job.info,
                        image,
                        size: job.size,
                        layout,
                        duration: start.elapsed(),
                    })
                })();
                if warm {
                    if let Ok(pic) = result {
                        replay.prepare(pic, fresh);
                    }
                    continue;
                }
                // 先に描画結果を渡す。リサイズ中など、次の指示が来ていれば圧縮は省く。
                let save = result.as_ref().ok().filter(|_| fresh).cloned();
                if results.send((id, result)).is_err() {
                    break;
                }
                super::wake();
                if let Some(pic) = save
                    && jobs.is_empty()
                {
                    replay.add(&pic);
                }
            }
        });
        Self {
            tx,
            redraw,
            rx,
            ahead,
            initial,
        }
    }
}

pub(super) struct Screen {
    pub size: Size,
    pub extra: u32,
    pub picture: Option<Painting>,
    // 配色の試し描きだけを重ねる。表示履歴・値照会・保存は確定済みの picture を使う。
    pub preview: Option<Painting>,
    pub hits: Vec<(usize, Rect)>,
    pub timeline: Option<Rect>,
    pub preedit: String,
    pub selection: Option<[f64; 4]>,
    pub focused: bool,
    status: Option<(String, overlay::Status)>,
    pub console: Option<overlay::Console>,
    // 窓自体をリサイズ中の仮表示に限り、描画済みの画像とカーソルを同じ変換で扱う。
    display: [f64; 2],
    pub dirty: bool,
    pub system_dark: bool,
    pub dark: bool,
    title: Option<std::ffi::OsString>,
    last: Option<(Style, Prompt)>,
}
impl Screen {
    pub fn new() -> Self {
        Self {
            size: Size::screen(0, 0, 1.),
            extra: 0,
            picture: None,
            preview: None,
            hits: vec![],
            timeline: None,
            preedit: String::new(),
            selection: None,
            focused: true,
            status: None,
            console: None,
            display: [0., 1.],
            dirty: true,
            system_dark: false,
            dark: false,
            title: None,
            last: None,
        }
    }
    pub fn plot_size(&self) -> Size {
        Size {
            height: self.size.height.saturating_sub(self.extra).max(1),
            ..self.size
        }
    }
    pub fn in_plot(&self, [x, y]: [f64; 2]) -> [f64; 2] {
        let [left, k] = self.display;
        [(x - left) / k, y / k]
    }
    pub fn selected_region(&self, a: [f64; 2], b: [f64; 2]) -> Option<[f64; 4]> {
        let pic = self.picture.as_ref()?;
        zoom::select(
            &pic.layout.geometry,
            &pic.frame.view,
            self.in_plot(a),
            self.in_plot(b),
            3. * self.size.scale / self.display[1],
        )
    }
    pub fn over_console(&self, pos: [f64; 2]) -> bool {
        self.last.as_ref().is_some_and(|(_, p)| {
            p.shell_output.is_some()
                && pos[1]
                    >= f64::from(self.size.height)
                        - self.size.scale * overlay::dock_height(p, self.size)
        })
    }
    pub fn set_status(&mut self, status: overlay::Status) -> String {
        let text = status.text();
        self.status = Some((text.clone(), status));
        text
    }
    fn popup(&mut self, c: &Control) -> Option<(Style, Prompt)> {
        let mut p = Prompt::default();
        if let (Some(limits), Some(pic)) = (self.selection, &self.picture) {
            let v = &pic.frame.view;
            p.note = zoom::caption(v, &pic.info.fields[v.var], limits);
            return Some((Style::Message, p));
        }
        if let Some(menu) = c.panels.last() {
            p = c.menu_prompt(menu);
            if menu.id == Menu::Colors {
                if let Some((Style::Menu, old)) = &self.last
                    && old.status == p.status
                    && old.line == p.line
                {
                    // ポインターを下の行へ動かしても、その行を中央に移動させない。
                    p.menu_start = old.menu_start;
                }
                if let Some(pic) = &self.picture
                    && pic.layout.bar[2] > 0.
                {
                    p.legend_top =
                        Some((pic.layout.bar[1] * self.display[1] / self.size.scale) as u32);
                }
            }
            if matches!(
                menu.id,
                Menu::Variables
                    | Menu::Style
                    | Menu::Build
                    | Menu::MainVar
                    | Menu::WindVar
                    | Menu::ContourVar
                    | Menu::InitialLayers
                    | Menu::Details
            ) {
                let vars = match &c.original.inventory {
                    crate::catalog::Inventory::Dataset { vars, .. } => vars.as_slice(),
                    crate::catalog::Inventory::Files => &[],
                };
                p.symbols = crate::render::names::name_symbols(
                    c.info.fields.iter().map(|m| m.name.as_str()).chain(
                        vars.iter()
                            .flat_map(|(key, name)| [key.as_str(), name.as_str()]),
                    ),
                );
            }
            return Some((
                if menu.is_form() {
                    Style::Form
                } else {
                    Style::Menu
                },
                p,
            ));
        }
        if let Some(console) = &mut self.console
            && self.preedit.is_empty()
            && c.editors[1].line().is_empty()
        {
            return Some((Style::Input, console.prompt(self.size)));
        }
        if c.notice.is_empty()
            && (!self.focused
                || (self.preedit.is_empty()
                    && c.editors[1].line().is_empty()
                    && c.editors[1].feedback().is_empty()))
        {
            if let (Some(ij), Some(pic)) = (c.hover, &self.picture)
                && Arc::ptr_eq(&pic.info, &c.info)
                && pic.frame.view == c.view
                && ij[0] < pic.frame.nx()
                && ij[1] < pic.frame.ny()
            {
                let value = c.read_value(&pic.frame, ij);
                p.note = self.set_status(value);
                return Some((Style::Message, p));
            }
            return None;
        }
        let mut p = c.prompt(1);
        if !self.preedit.is_empty() {
            p.line.insert_str(p.cursor, &self.preedit);
            p.cursor += self.preedit.len()
        }
        if self.focused && (!p.line.is_empty() || !c.editors[1].feedback().is_empty()) {
            Some((Style::Input, p))
        } else if !c.notice.is_empty() {
            p.note = c.notice.clone();
            Some((Style::Message, p))
        } else {
            None
        }
    }

    pub fn update(&mut self, c: &Control) -> Result<Response> {
        let popup = self.popup(c);
        let size = self.size;
        let extra = match &popup {
            Some((Style::Input, p)) => (overlay::dock_height(p, size) * size.scale).ceil() as u32,
            _ => 0,
        };
        let mut response = Response {
            theme: Some(c.config.theme),
            alt_icon: Some(c.config.alt_icon),
            extra_height: extra,
            ime: c
                .panels
                .last()
                .map_or_else(|| c.editors[1].in_path(), panel::Panel::allows_ime),
            ..Default::default()
        };
        if size.width == 0 || size.height == 0 || (!self.dirty && popup == self.last) {
            return Ok(response);
        }
        self.dirty = false;
        self.last = popup;
        let (width, height) = (size.width, size.height);
        let colors = theme(self.dark);
        let background = || -> Result<ImageSurface> {
            let img = screen_image(width, height)?;
            let cr = Context::new(&img)?;
            rgb(&cr, colors.canvas);
            cr.paint()?;
            Ok(img)
        };
        self.hits.clear();
        self.timeline = None;
        self.display = [0., 1.];
        let img = if let Some(pic) = self.preview.as_ref().or(self.picture.as_ref()) {
            let src = pic.size;
            // 入力行が増えても、実際に確保できた領域以外は図から引かない。
            // ウィンドウの拡張を待つ間も同じピクセルを使う。
            let target_height = self.plot_size().height;
            if let Some(name) = pic
                .info
                .sources
                .get(pic.frame.view.var)
                .and_then(|s| std::path::Path::new(s).file_name())
                && self.title.as_deref() != Some(name)
            {
                self.title = Some(name.to_owned());
                response.title = Some(format!("Viloka — {}", name.to_string_lossy()));
            }
            if src.width == width && src.height <= target_height {
                // 通常のコマ送りでは画素の所有権を共有し、全画面の複写を省く。
                if src.height == height && self.last.is_none() {
                    response.pixels = Some(Pixels {
                        width,
                        height,
                        bytes: pic.image.clone(),
                    });
                    return Ok(response);
                }
                let mut img = screen_image(width, height)?;
                img.data()?[..pic.image.len()].copy_from_slice(&pic.image);
                if src.height < height {
                    let cr = Context::new(&img)?;
                    cr.rectangle(
                        0.,
                        src.height as f64,
                        width as f64,
                        (height - src.height) as f64,
                    );
                    rgb(&cr, colors.canvas);
                    cr.fill()?;
                }
                img
            } else {
                // 窓の寸法が変わり、新しい図が届くまでの仮表示。
                let k = (f64::from(width) / f64::from(src.width))
                    .min(f64::from(target_height) / f64::from(src.height))
                    .min(1.);
                let left = (width as f64 - src.width as f64 * k) * 0.5;
                self.display = [left, k];
                let mut original = screen_image(src.width, src.height)?;
                original.data()?.copy_from_slice(&pic.image);
                let img = background()?;
                let cr = Context::new(&img)?;
                cr.translate(left, 0.);
                cr.scale(k, k);
                cr.set_source_surface(&original, 0., 0.)?;
                cr.rectangle(0., 0., src.width as f64, src.height as f64);
                cr.fill()?;
                drop(cr);
                img
            }
        } else {
            if self.title.take().is_some() {
                response.title = Some("Viloka".to_owned());
            }
            background()?
        };
        if let Some((style, p)) = &mut self.last {
            let cr = Context::new(&img)?;
            let marker = c.inspect.or_else(|| {
                self.picture
                    .as_ref()
                    .filter(|pic| pic.frame.view.series)
                    .and(c.hover)
            });
            if let (Some(pic), Some(ij)) = (&self.picture, marker)
                && Arc::ptr_eq(&pic.info, &c.info)
                && pic.frame.view == c.view
                && let Some([px, py]) =
                    crate::render::series::sample_point(&pic.frame, &pic.layout.geometry, ij)
            {
                let [left, k] = self.display;
                cr.arc(
                    left + k * px,
                    k * py,
                    6.4 * size.scale,
                    0.,
                    std::f64::consts::TAU,
                );
                rgb(&cr, colors.canvas);
                cr.fill()?;
                cr.arc(
                    left + k * px,
                    k * py,
                    4.25 * size.scale,
                    0.,
                    std::f64::consts::TAU,
                );
                rgb(&cr, colors.accent);
                cr.fill()?;
            }
            if *style == Style::Menu {
                let menu = c.panels.last().map(|panel| panel.id);
                let timeline = menu.and_then(|menu| match menu {
                    Menu::Browse(axis) => Some((
                        if axis == Axis::Time {
                            c.view.t
                        } else {
                            c.view.pick(axis).first()
                        },
                        commands::positions(&c.view, c.m(), axis),
                    )),
                    _ => None,
                });
                (self.hits, self.timeline) = overlay::draw_menu(
                    &cr,
                    &Fonts::new()?,
                    size,
                    p,
                    self.dark,
                    timeline,
                    menu == Some(Menu::Colors),
                )?;
                if menu == Some(Menu::Colors) {
                    p.menu_start = self
                        .hits
                        .iter()
                        .find(|(i, _)| *i < p.menu.len())
                        .map(|x| x.0);
                }
            } else if *style == Style::Message
                && let Some((text, status)) = &self.status
                && *text == p.note
            {
                status.draw(&cr, &Fonts::new()?, size, self.dark)?;
            } else {
                self.hits = overlay::draw(&cr, &Fonts::new()?, size, p, *style, self.dark)?;
            }
        }
        response.pixels = Some(Pixels {
            width,
            height,
            bytes: Arc::new(img.take_data()?),
        });
        Ok(response)
    }
}

// 既に取り寄せた面は再投影・配色変更・参照線移動に再利用する。
fn same_data(a: &View, b: &View) -> bool {
    crate::engine::same_values(a, b)
        && a.transform == b.transform
        && a.range_region == b.range_region
        && (a.range_at == b.range_at || a.varies(Axis::Time))
        && (a.range_region.is_none() || (a.region == b.region && a.projection == b.projection))
        && (a.wind.is_none()
            || a.region == b.region
            || a.range_region.is_none() && !a.all_levels && !a.exact_range)
        && a.restored_scale == b.restored_scale
        && a.all_levels == b.all_levels
        && a.exact_range == b.exact_range
}

#[derive(Default)]
pub(super) struct Cache {
    pool: VecDeque<(Arc<Frame>, usize)>,
    // 手元に最後に届いた換算前の格子。丸め後の値からは原値を復元できない。
    native: Option<Arc<Frame>>,
    // 領域を動かすたびに同じ配列を何枚分も計上しない。
    current: std::sync::Weak<Frame>,
    bytes: usize,
}
fn layer_bytes(source: &Frame) -> usize {
    source
        .layers
        .iter()
        .map(|l| {
            l.values.len() * 4
                + l.samples.as_ref().map_or(0, |x| x.len() * 4)
                + l.counts.as_ref().map_or(0, |x| x.len() * 2)
        })
        .sum()
}

fn reusable(f: &Frame, v: &View) -> bool {
    if f.display.is_some() {
        // 配色を変えても階級・境界・風の間引き位置は変わらない。階級を
        // 変える手動レンジ等まで再利用すると正しい値に戻せない。
        same_classes(&f.view, v)
    } else {
        same_data(&f.view, v)
    }
}
pub(super) fn same_classes(a: &View, b: &View) -> bool {
    if a.t != b.t || a.z != b.z {
        return false;
    }
    if a == b {
        return true;
    }
    // 画素位置・補間・風の抽出点を変えない装飾は表示側で描く。
    let mut other = a.clone();
    other.palette.clone_from(&b.palette);
    other.land = b.land;
    other.ref_axis = b.ref_axis;
    other.grid = b.grid;
    other.contours = b.contours;
    other.vectors.color = b.vectors.color;
    other.vectors.length = b.vectors.length;
    other == *b
}
impl Cache {
    pub fn resized(&mut self) {
        self.pool.retain(|(f, _)| f.display.is_none());
        self.bytes = self.pool.iter().map(|(_, n)| n).sum();
    }
    pub fn shown(&mut self, f: &Arc<Frame>) {
        self.current = Arc::downgrade(f);
    }
    fn current(&self, v: &View) -> Option<Arc<Frame>> {
        self.current
            .upgrade()
            .filter(|f| f.display.is_none() && same_data(&f.view, v))
    }
    pub fn contains(&self, v: &View) -> bool {
        self.pool.iter().rev().any(|(f, _)| reusable(f, v)) || self.current(v).is_some()
    }
    pub fn get(&mut self, v: &View) -> Option<Arc<Frame>> {
        let f = if let Some(f) = self.current(v) {
            f
        } else {
            let i = self.pool.iter().rposition(|(f, _)| reusable(f, v))?;
            let (f, n) = self.pool.remove(i)?;
            self.pool.push_back((f.clone(), n));
            f
        };
        let frame = if f.view == *v {
            f.clone()
        } else {
            Arc::new(Frame {
                view: v.clone(),
                ..(*f).clone()
            })
        };
        Some(frame)
    }
    fn source(&self, v: &View, info: &Description, cloud: bool) -> Option<Arc<Frame>> {
        self.native
            .as_ref()
            .filter(|f| crate::engine::can_rebuild(f, v, &info.fields, cloud, true))
            .or_else(|| {
                self.pool
                    .iter()
                    .rev()
                    .map(|(f, _)| f)
                    .find(|f| crate::engine::can_rebuild(f, v, &info.fields, cloud, false))
            })
            .cloned()
            .or_else(|| {
                self.current
                    .upgrade()
                    .filter(|f| crate::engine::can_rebuild(f, v, &info.fields, cloud, false))
            })
    }

    pub fn converted(&mut self, source: Arc<Frame>, info: &Description) -> Result<Arc<Frame>> {
        let mut f = (*source).clone();
        crate::units::apply(&info.fields, &mut f)?;
        crate::preset::apply_scale(&mut f)?;
        if layer_bytes(&source) <= (128 * 1024 * 1024).min(crate::runtime::time_cache_limit()) {
            self.native = Some(source);
        }
        Ok(Arc::new(f))
    }

    pub fn can_draw(&self, v: &View, info: &Description) -> bool {
        self.contains(v) || self.source(v, info, true).is_some()
    }
    pub fn for_view(
        &mut self,
        v: &View,
        info: &Description,
        cloud: bool,
        client: Option<&Client>,
    ) -> Result<Option<Arc<Frame>>> {
        if let Some(f) = self.get(v) {
            return Ok(Some(f));
        }
        let Some(source) = self.source(v, info, cloud) else {
            return Ok(None);
        };
        let (frame, bounds) = crate::engine::rebuild(&source, v, &info.fields)?;
        if let (Some(bounds), Some(client)) = (bounds, client) {
            // 同じ縮尺を時刻送りや SSH 先での保存にも使う。格子は送らない。
            client.tx.send(Request::Scale(
                crate::engine::stats_key(v),
                Box::new(bounds),
            ))?;
        }
        let frame = Arc::new(frame);
        if !source
            .layers
            .iter()
            .zip(&frame.layers)
            .all(|(a, b)| Arc::ptr_eq(&a.values, &b.values))
        {
            self.add(frame.clone(), cloud);
        }
        Ok(Some(frame))
    }
    pub fn add(&mut self, frame: Arc<Frame>, cloud: bool) {
        if frame.display.is_some() {
            if self.contains(&frame.view) {
                return;
            }
        } else {
            if self
                .pool
                .iter()
                .any(|(f, _)| f.display.is_none() && same_data(&f.view, &frame.view))
            {
                return;
            }
            // 保存のために得た格子を、先にある画面専用の色番号で捨てない。
            self.pool.retain(|(f, n)| {
                let replace = f.display.is_some() && same_data(&f.view, &frame.view);
                if replace {
                    self.bytes -= n;
                }
                !replace
            });
        }
        let n = layer_bytes(&frame)
            + frame.display.as_ref().map_or(0, |d| {
                d.wind.len() * size_of::<u32>() + d.raster.as_ref().map_or(0, |r| r.data.len())
            })
            + frame
                .dims
                .iter()
                .map(|d| d.values.len() * 8 + d.bounds.len() * 16)
                .sum::<usize>();
        // 0.5° の比湿と風で約40コマ。高解像度場でも最低1コマは残す。
        let limit = if cloud && frame.view.map() && frame.view.filters.time.is_some() {
            // 時間フィルター使用時は隣接する入力面にメモリを配分する。
            64
        } else if frame.display.is_none()
            && frame.view.op == crate::view::Operation::Raw
            && !frame.view.filters.active()
            && frame.view.map()
        {
            128
        } else {
            320
        } * 1024
            * 1024;
        self.pool.push_back((frame, n));
        self.bytes += n;
        while self.pool.len() > 1 && (self.pool.len() > 512 || self.bytes > limit) {
            self.bytes -= self.pool.pop_front().unwrap().1
        }
    }
}
