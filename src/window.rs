//! 描画済みの面を表示する。端末とはフォーカスも入力イベントも共有しない。
#[cfg(any(not(target_os = "macos"), test))]
use crate::theme::pixel;
use crate::{
    config::ThemeMode,
    editor::Key,
    theme::{Theme, theme},
};
use anyhow::{Result, ensure};
#[cfg(not(target_os = "macos"))]
use softbuffer::{Context, Surface};
use std::{
    rc::Rc,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    dpi::{LogicalSize, PhysicalPosition, PhysicalSize},
    event::{
        ElementState, Ime as ImeEvent, MouseButton, MouseScrollDelta, StartCause, WindowEvent,
    },
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    keyboard::{Key as LogicalKey, KeyCode, ModifiersState, NamedKey, PhysicalKey},
    window::{CursorIcon, Window, WindowId},
};

#[cfg(target_os = "macos")]
pub(crate) mod activity;
mod focus;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(test)]
mod tests;
mod zoom;

// X11 は RGBA を使う。更新時は assets で rsvg-convert -w 192 -o app-icon.png app-icon.svg。
#[cfg(any(not(target_os = "macos"), test))]
fn window_icon(alt: bool) -> Option<winit::window::Icon> {
    let png: &[u8] = if alt {
        include_bytes!("../assets/app-icon-alt.png")
    } else {
        include_bytes!("../assets/app-icon.png")
    };
    let mut reader = png::Decoder::new(std::io::Cursor::new(png))
        .read_info()
        .ok()?;
    let mut rgb = vec![0; reader.output_buffer_size()?];
    let image = reader.next_frame(&mut rgb).ok()?;
    let rgba = rgb
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|&[r, g, b]| [r, g, b, 255])
        .collect();
    winit::window::Icon::from_rgba(rgba, image.width, image.height).ok()
}

type Point = [f64; 2];

/// 押した時点の操作対象を保つ。メニューをドラッグしても地図の選択にはしない。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Pointer {
    #[default]
    Plain,
    Plot,
    Button,
    /// つまみの中心からつかんだ位置までの物理画素数。レールを押した場合は 0。
    Slider(f64),
}

impl Pointer {
    fn cursor(self, pressed: bool) -> CursorIcon {
        match self {
            Self::Slider(_) if pressed => CursorIcon::Grabbing,
            Self::Slider(_) => CursorIcon::Grab,
            Self::Button => CursorIcon::Pointer,
            Self::Plain | Self::Plot => CursorIcon::Default,
        }
    }
}

#[derive(Clone, Copy)]
struct Press {
    start: Point,
    target: Pointer,
}

impl Press {
    fn position(self, [x, y]: Point) -> Point {
        match self.target {
            Pointer::Slider(dx) => [x - dx, y],
            _ => [x, y],
        }
    }

    fn selection(self, to: Point, scale: f64) -> Option<(Point, Point)> {
        (self.target == Pointer::Plot && dragged(self.start, to, scale)).then_some((self.start, to))
    }
}

static PROXY: OnceLock<EventLoopProxy<()>> = OnceLock::new();
static WAKE_QUEUED: AtomicBool = AtomicBool::new(false);

/// 計算・通信・入力の結果をチャネルに積んだ後に呼ぶ。データは通知に載せない。
pub(crate) fn wake() {
    if let Some(proxy) = PROXY.get()
        && !WAKE_QUEUED.swap(true, Ordering::AcqRel)
    {
        let _ = proxy.send_event(());
    }
}

#[derive(Debug)]
pub enum Event {
    Key(Key),
    /// 矢印の初回押下は Key。自動リピートと解放を区別して表示側で順送りする。
    Repeat(Key),
    Release(Key),
    Preedit(String),
    Dark(bool),
    Resize {
        width: u32,
        height: u32,
        /// 全画面でも図の寸法を固定したまま補完まで表示できる下余白。
        fixed: u32,
        /// 通常の窓で実際に伸びた高さ。
        gained: u32,
        scale: f64,
    },
    Click(Point),
    Hover(Point),
    Leave,
    /// Shift + クリックで指定した格子点の時系列。
    Series(Point),
    Context(Point),
    Drag(Point, Point),
    Selecting(Option<(Point, Point)>),
    /// 正が上向き。トラックパッドの端数は行単位に換算する。
    Scroll(Point, f64),
    PageScroll(isize),
    Focus(bool),
    /// 新しい画素をウィンドウシステムに渡した。選択枠の再描画は数えない。
    Presented,
    /// 作成予定の窓の寸法。実寸は後続の Resize で確定する。
    #[cfg(target_os = "macos")]
    Prepare {
        size: PhysicalSize<u32>,
        scale: f64,
        dark: bool,
    },
    Close,
    Tick,
}

pub struct Pixels {
    pub width: u32,
    pub height: u32,
    /// Cairo RGB24。ネイティブエンディアンの 0xXXRRGGBB、1画素4バイト。
    pub bytes: Arc<cairo::ImageSurfaceDataOwned>,
}

#[cfg(any(not(target_os = "macos"), test))]
impl Pixels {
    fn copy_to(&self, out: &mut [u32]) -> Result<()> {
        let (words, tail) = self.bytes.as_chunks::<4>();
        ensure!(
            tail.is_empty() && out.len() == words.len(),
            "画面の寸法と画素数が一致しません"
        );
        for (px, &word) in out.iter_mut().zip(words) {
            *px = u32::from_ne_bytes(word) & 0xffffff;
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct Response {
    pub pointer: Pointer,
    pub pixels: Option<Pixels>,
    pub theme: Option<ThemeMode>,
    pub alt_icon: Option<bool>,
    pub close: bool,
    pub title: Option<String>,
    /// 利用者が要求した処理または再生が続いている間だけ true。
    pub active: bool,
    /// 時刻アニメーションの再生中だけ、次の表示時刻を正確に待つ。
    pub playback: bool,
    /// 検索やファイル名の入力では IME の変換を許可する。
    pub ime: bool,
    /// 入力行などを開いている間だけ要求する下辺の高さ（物理画素）。
    pub extra_height: u32,
    /// Tick への応答で次の通信確認までの待ち時間を指定できる。
    pub next_tick: Option<Duration>,
}

pub fn run(
    title: &str,
    alt_icon: bool,
    callback: impl FnMut(Event) -> Result<Response>,
) -> Result<()> {
    // `__display` may be spawned by the local SSH listener, so capture the
    // foreground terminal in this process immediately before creating a window.
    let previous_focus = focus::capture();
    let mut builder = EventLoop::builder();
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        builder
            .with_activation_policy(ActivationPolicy::Regular)
            .with_activate_ignoring_other_apps(true)
            .with_default_menu(false);
    }
    let event_loop = builder.build()?;
    let _ = PROXY.set(event_loop.create_proxy());
    let mut app = App {
        title: title.into(),
        alt_icon,
        callback,
        display: None,
        error: None,
        deadline: Instant::now(),
        tick_sent: false,
        previous_focus,
        #[cfg(target_os = "macos")]
        activity: None,
    };
    let result = event_loop.run_app(&mut app);
    // Usually this was done immediately before `el.exit()` in `send`; retain a
    // fallback for an event-loop error or a platform-initiated shutdown.
    app.restore_focus();
    result?;
    match app.error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

struct App<F> {
    title: String,
    alt_icon: bool,
    callback: F,
    display: Option<Display>,
    error: Option<anyhow::Error>,
    deadline: Instant,
    tick_sent: bool,
    previous_focus: Option<focus::Previous>,
    #[cfg(target_os = "macos")]
    activity: Option<activity::Activity>,
}

impl<F: FnMut(Event) -> Result<Response>> App<F> {
    fn restore_focus(&mut self) {
        if let Some(previous) = self.previous_focus.take()
            && let Some(display) = &self.display
        {
            // `focus::restore` checks the current foreground window/application before
            // acting, so switching away from Viloka while it is open is never overwritten.
            focus::restore(previous, &display.window);
        }
    }

    fn init(&mut self, el: &ActiveEventLoop) -> Result<()> {
        if self.display.is_some() {
            return Ok(());
        }
        let monitor = el
            .primary_monitor()
            .or_else(|| el.available_monitors().next());
        let size = monitor
            .as_ref()
            .map(|m| m.size().to_logical::<f64>(m.scale_factor()))
            .unwrap_or(LogicalSize::new(1280., 900.));
        let width = (size.width - 56.)
            .min((size.height - 340.) * 2.)
            .clamp(420., 1100.);
        let height = (width * 0.5 + 150.).min(size.height - 190.).max(320.);
        let attr = Window::default_attributes()
            .with_title(&self.title)
            .with_active(true)
            .with_inner_size(LogicalSize::new(width, height))
            .with_min_inner_size(LogicalSize::new(390., 300.));
        #[cfg(not(target_os = "macos"))]
        let attr = attr.with_window_icon(window_icon(self.alt_icon));
        #[cfg(target_os = "macos")]
        let attr = {
            use winit::platform::macos::WindowAttributesExtMacOS;
            mac::set_application_icon(self.alt_icon);
            attr.with_accepts_first_mouse(true)
        };
        #[cfg(target_os = "macos")]
        if let Some(m) = monitor {
            let scale = m.scale_factor();
            let size = LogicalSize::new(width, height).to_physical(scale);
            let dark = el.system_theme() == Some(winit::window::Theme::Dark);
            self.send(el, Event::Prepare { size, scale, dark })?;
            if el.exiting() {
                return Ok(());
            }
        }
        let window = Rc::new(el.create_window(attr)?);
        // 起動時のみ。後の更新では、端末に戻したフォーカスを奪わない。
        window.focus_window();
        let system_dark =
            el.system_theme().or_else(|| window.theme()) == Some(winit::window::Theme::Dark);
        #[cfg(target_os = "macos")]
        let surface = mac::Surface::new(&window)?;
        #[cfg(not(target_os = "macos"))]
        let surface = {
            let context = Context::new(window.clone()).map_err(surface_error)?;
            Surface::new(&context, window.clone()).map_err(surface_error)?
        };
        let mut display = Display {
            window,
            mode: ThemeMode::System,
            system_dark,
            surface,
            size: PhysicalSize::new(0, 0),
            scale: 1.,
            pixels: None,
            pending: false,
            strip: Strip::default(),
            mouse: None,
            press: None,
            pointer: Pointer::Plain,
            cursor: CursorIcon::Default,
            series_press: false,
            modifiers: ModifiersState::empty(),
            composing: false,
            ime: false,
        };
        let initial = display.resize(display.window.inner_size(), display.window.scale_factor())?;
        self.display = Some(display);
        if system_dark {
            self.send(el, Event::Dark(true))?;
        }
        if let Some(e) = initial {
            self.send(el, e)?
        }
        Ok(())
    }

    fn send(&mut self, el: &ActiveEventLoop, e: Event) -> Result<()> {
        #[cfg(target_os = "linux")]
        if matches!(e, Event::Presented)
            && let Some(previous) = &mut self.previous_focus
            && let Some(display) = &self.display
        {
            previous.on_first_frame(&display.window);
        }
        let tick = matches!(e, Event::Tick);
        let closing = matches!(e, Event::Close);
        let reply = (self.callback)(e)?;
        if closing || reply.close {
            // Restore before the platform destroys or deactivates the Viloka window.
            self.restore_focus();
            el.exit();
            return Ok(());
        }
        #[cfg(target_os = "macos")]
        activity::Activity::update(&mut self.activity, &reply);
        if tick || reply.next_tick.is_some() {
            let next = Instant::now() + reply.next_tick.unwrap_or(Duration::from_millis(12));
            self.deadline = if tick { next } else { next.min(self.deadline) };
        }
        if let Some(display) = &mut self.display {
            if let Some(alt) = reply.alt_icon
                && alt != self.alt_icon
            {
                #[cfg(target_os = "macos")]
                mac::set_application_icon(alt);
                #[cfg(not(target_os = "macos"))]
                display.window.set_window_icon(window_icon(alt));
                self.alt_icon = alt;
            }
            display.pointer = reply.pointer;
            let cursor = display.press.map_or_else(
                || display.pointer.cursor(false),
                |press| press.target.cursor(true),
            );
            // 標準テーマのない X11 では openhand が移動矢印、closedhand が
            // X 字になる。X の標準フォントにもある指差しを使う。
            #[cfg(target_os = "linux")]
            let cursor = if matches!(cursor, CursorIcon::Grab | CursorIcon::Grabbing)
                && winit::platform::x11::ActiveEventLoopExtX11::is_x11(el)
            {
                CursorIcon::Pointer
            } else {
                cursor
            };
            if display.cursor != cursor {
                display.cursor = cursor;
                display.window.set_cursor(cursor);
            }
            if display.ime != reply.ime {
                // 入力ソース自体は変更しない。英数コマンドには IME の変換前のキーを使う。
                display.ime = reply.ime;
                display.window.set_ime_allowed(reply.ime);
            }
            if let Some(mode) = reply.theme
                && mode != display.mode
            {
                display.mode = mode;
                display.window.set_theme(match mode {
                    ThemeMode::System => None,
                    ThemeMode::Light => Some(winit::window::Theme::Light),
                    ThemeMode::Dark => Some(winit::window::Theme::Dark),
                });
                display.window.request_redraw();
                // 固定中に OS の外観が変わっていても、追従に戻した時点で反映する。
                if mode == ThemeMode::System
                    && let Some(current) = el.system_theme().or_else(|| display.window.theme())
                {
                    let dark = current == winit::window::Theme::Dark;
                    if display.system_dark != dark {
                        display.system_dark = dark;
                        return self.send(el, Event::Dark(dark));
                    }
                }
            }
            if let Some(title) = reply.title
                && self.title != title
            {
                display.window.set_title(&title);
                self.title = title;
            }
            if let Some(image) = reply.pixels
                && image.width == display.size.width
                && image.height == display.size.height
            {
                display.pixels = Some(image);
                display.pending = true;
                display.window.request_redraw();
            }
            if let Some(resize) = display.strip_height(reply.extra_height)? {
                return self.send(el, resize);
            }
        }
        Ok(())
    }
    fn finish_on_error(&mut self, el: &ActiveEventLoop, r: Result<()>) {
        if let Err(error) = r {
            self.error = Some(error);
            el.exit();
        }
    }
    fn tick(&mut self, el: &ActiveEventLoop) {
        if self.display.is_some() && !el.exiting() {
            self.tick_sent = true;
            let result = self.send(el, Event::Tick);
            self.finish_on_error(el, result);
        }
    }
}

impl<F: FnMut(Event) -> Result<Response>> ApplicationHandler for App<F> {
    // RedrawRequested の前に描画結果を受け取る。待機直前に拾うと1周期遅れる。
    fn new_events(&mut self, el: &ActiveEventLoop, _: StartCause) {
        self.tick_sent = false;
        if Instant::now() >= self.deadline {
            self.tick(el);
        }
    }
    fn user_event(&mut self, el: &ActiveEventLoop, (): ()) {
        WAKE_QUEUED.store(false, Ordering::Release);
        // macOS は再描画の直前にユーザー通知をまとめて処理する。処理中の次の
        // 完了通知は次の周期を即座に起こし、表示待ちのコマを追い越さない。
        if self.tick_sent {
            self.deadline = Instant::now();
        } else {
            self.tick(el);
        }
    }
    fn resumed(&mut self, el: &ActiveEventLoop) {
        let result = self.init(el);
        self.finish_on_error(el, result)
    }
    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, e: WindowEvent) {
        if el.exiting() {
            return;
        }
        let Some(display) = &mut self.display else {
            return;
        };
        if id != display.window.id() {
            return;
        }
        let result = match display.event(e) {
            Ok(Some(e)) => self.send(el, e),
            Ok(None) => Ok(()),
            Err(e) => Err(e),
        };
        self.finish_on_error(el, result)
    }
    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        if el.exiting() {
            return;
        }
        el.set_control_flow(ControlFlow::WaitUntil(self.deadline));
    }
}

#[cfg(not(target_os = "macos"))]
fn surface_error(e: softbuffer::SoftBufferError) -> anyhow::Error {
    anyhow::anyhow!("描画ウィンドウを更新できません。{e}")
}

#[derive(Default)]
struct Strip {
    // 画面下端まで窓を伸ばせない分だけ、入力前から図の下に確保する。
    fixed: u32,
    limit: u32,
    requested: u32,
    gained: u32,
    pending: Option<(u32, u32)>,
}
impl Strip {
    fn reserve(&mut self, height: u32, limit: u32, rows: u32, locked: bool) {
        if locked {
            self.gained = 0;
            self.pending = None;
        }
        let base = height.saturating_sub(self.gained);
        self.limit = if locked { base } else { limit.max(base) };
        self.fixed = rows.saturating_sub(self.limit - base);
    }
    fn set(&mut self, extra: u32, height: u32, limit: u32, locked: bool) -> Option<u32> {
        // 入力直後に Tab が来ても、最初の拡張結果を受け取ってから差分を要求する。
        // その時点の最新の要求量は Resize への応答で届く。
        if locked {
            self.gained = 0;
            self.pending = None;
            self.requested = extra;
            return None;
        }
        if extra == self.requested || self.pending.is_some() {
            return None;
        }
        self.requested = extra;
        let base = height.saturating_sub(self.gained);
        let target = base.saturating_add(extra).min(limit.max(base));
        if target == height {
            return None;
        }
        self.pending = Some((base, target));
        Some(target)
    }
    fn resized(&mut self, height: u32) {
        if let Some((base, target)) = self.pending.take() {
            // 画面端やウィンドウマネージャーの制約で拡張できなかった分は戻さない。
            self.gained = height.saturating_sub(base).min(target - base)
        }
    }
}

struct Display {
    window: Rc<Window>,
    mode: ThemeMode,
    system_dark: bool,
    #[cfg(target_os = "macos")]
    surface: mac::Surface,
    #[cfg(not(target_os = "macos"))]
    surface: Surface<Rc<Window>, Rc<Window>>,
    size: PhysicalSize<u32>,
    scale: f64,
    pixels: Option<Pixels>,
    pending: bool,
    strip: Strip,
    mouse: Option<Point>,
    press: Option<Press>,
    pointer: Pointer,
    cursor: CursorIcon,
    series_press: bool,
    modifiers: ModifiersState,
    composing: bool,
    ime: bool,
}

impl Display {
    fn strip_height(&mut self, extra: u32) -> Result<Option<Event>> {
        if self.strip.requested == extra {
            return Ok(None);
        }
        let w = &self.window;
        let locked = w.fullscreen().is_some()
            || (self.strip.gained == 0 && w.is_maximized())
            || w.is_minimized() == Some(true)
            || self.size.height == 0;
        let limit = self.strip.limit;
        let old = self.strip.gained;
        let Some(target) = self.strip.set(extra, self.size.height, limit, locked) else {
            return Ok((self.strip.gained != old).then_some(Event::Resize {
                width: self.size.width,
                height: self.size.height,
                fixed: self.strip.fixed,
                gained: self.strip.gained,
                scale: self.scale,
            }));
        };
        if let Some(actual) = w.request_inner_size(PhysicalSize::new(self.size.width, target)) {
            return self.resize(actual, self.scale);
        }
        Ok(None)
    }
    fn resize(&mut self, size: PhysicalSize<u32>, scale: f64) -> Result<Option<Event>> {
        let PhysicalSize { width, height } = size;
        let previous = (self.strip.fixed, self.strip.gained);
        let user_resize = self.strip.pending.is_none() && self.size != size;
        self.strip.resized(height);
        let w = &self.window;
        // 入力欄の拡張でちょうど画面を満たすと、OS もこの窓を最大化と判定し得る。
        // その場合は自分で伸ばした高さを保持し、閉じるときに元に戻す。
        let external = self.strip.gained == 0 || user_resize;
        let mut locked = w.fullscreen().is_some() || (external && w.is_maximized());
        // Wayland では最初の描画前に出力先が未通知のことがある。通常窓は
        // 高さの上限が分かるまで拡張を試し、実際に増えた寸法だけを使う。
        let limit = w.current_monitor().map_or(u32::MAX, |monitor| {
            let (origin, work) = zoom::work_area(&monitor);
            // 手動で拡げる場合、macOS の is_maximized は偽のままになることがある。
            locked |= external && f64::from(w.outer_size().height) >= work[1] - 2. * scale;
            let top = w
                .inner_position()
                .map_or(origin[1] + 52. * scale, |p| f64::from(p.y));
            let inset = if cfg!(target_os = "macos") {
                0.
            } else {
                70. * scale
            };
            (origin[1] + work[1] - top - inset).floor() as u32
        });
        let u = crate::render::Size::screen(width, height.saturating_sub(self.strip.gained), scale)
            .scale;
        let rows = (crate::overlay::INPUT_MAX_HEIGHT * u).ceil() as u32;
        self.strip.reserve(height, limit, rows, locked);
        if self.size == size
            && self.scale == scale
            && previous == (self.strip.fixed, self.strip.gained)
        {
            return Ok(None);
        }
        self.size = size;
        self.scale = scale;
        self.press = None;
        self.pending = false;
        if width == 0 || height == 0 {
            return Ok(None);
        }
        #[cfg(target_os = "macos")]
        self.surface.resize(scale);
        #[cfg(not(target_os = "macos"))]
        self.surface
            .resize(width.try_into()?, height.try_into()?)
            .map_err(surface_error)?;
        self.window.set_ime_cursor_area(
            PhysicalPosition::new(22. * scale, height as f64 - 42. * scale),
            LogicalSize::new(1., 20.),
        );
        Ok(Some(Event::Resize {
            width,
            height,
            fixed: self.strip.fixed,
            gained: self.strip.gained,
            scale,
        }))
    }
    fn present(&mut self) -> Result<Option<Event>> {
        if self.size.width == 0 || self.size.height == 0 {
            return Ok(None);
        }
        let colors = theme(self.mode.is_dark(self.system_dark));
        let image = self
            .pixels
            .as_ref()
            .filter(|p| [p.width, p.height] == [self.size.width, self.size.height]);
        let selection = self
            .press
            .zip(self.mouse)
            .and_then(|(press, point)| press.selection(point, self.scale));
        self.window.pre_present_notify();
        #[cfg(target_os = "macos")]
        self.surface.present(image, selection, self.scale, colors)?;
        #[cfg(not(target_os = "macos"))]
        {
            let mut buffer = self.surface.buffer_mut().map_err(surface_error)?;
            if let Some(image) = image {
                image.copy_to(&mut buffer)?;
                if let Some((a, b)) = selection {
                    rectangle(
                        &mut buffer,
                        self.size.width as usize,
                        a,
                        b,
                        self.scale,
                        colors,
                    );
                }
            } else {
                buffer.fill(pixel(colors.canvas))
            }
            buffer.present().map_err(surface_error)?;
        }
        Ok(std::mem::take(&mut self.pending).then_some(Event::Presented))
    }
    fn event(&mut self, event: WindowEvent) -> Result<Option<Event>> {
        use WindowEvent::*;
        match event {
            CloseRequested => return Ok(Some(Event::Close)),
            ThemeChanged(value) if self.mode == ThemeMode::System => {
                self.system_dark = value == winit::window::Theme::Dark;
                self.window.request_redraw();
                return Ok(Some(Event::Dark(self.system_dark)));
            }
            Resized(size) => return self.resize(size, self.window.scale_factor()),
            Moved(_) if self.strip.pending.is_none() && self.strip.requested == 0 => {
                return self.resize(self.size, self.scale);
            }
            ScaleFactorChanged { scale_factor, .. } => {
                return self.resize(self.window.inner_size(), scale_factor);
            }
            RedrawRequested => return self.present(),
            Focused(focused) => {
                if !focused {
                    self.modifiers = ModifiersState::empty();
                    self.composing = false;
                    if self.press.take().is_some() {
                        self.window.request_redraw()
                    }
                }
                return Ok(Some(Event::Focus(focused)));
            }
            ModifiersChanged(m) => self.modifiers = m.state(),
            Ime(ImeEvent::Preedit(s, _)) if self.ime => {
                self.composing = !s.is_empty();
                return Ok(Some(Event::Preedit(s)));
            }
            Ime(ImeEvent::Commit(s)) if self.ime => {
                self.composing = false;
                return Ok(Some(Event::Key(Key::Paste(s))));
            }
            Ime(ImeEvent::Disabled) if self.composing => {
                self.composing = false;
                return Ok(Some(Event::Preedit(String::new())));
            }
            KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if event.state == ElementState::Released => {
                return Ok(arrow(&event.logical_key).map(Event::Release));
            }
            KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if !self.composing || !self.ime => {
                let key = &event.logical_key;
                let latin = (!self.ime
                    || self
                        .modifiers
                        .intersects(ModifiersState::CONTROL | ModifiersState::SUPER))
                .then(|| latin_key(key, event.physical_key, self.modifiers))
                .flatten();
                let key = latin.as_ref().unwrap_or(key);
                if let Some(larger) = zoom::shortcut(key, event.physical_key, self.modifiers) {
                    return self.zoom(larger);
                }
                if let LogicalKey::Named(k @ (NamedKey::PageUp | NamedKey::PageDown)) = key {
                    return Ok(Some(Event::PageScroll(if *k == NamedKey::PageUp {
                        -1
                    } else {
                        1
                    })));
                }
                if matches!(key, LogicalKey::Named(NamedKey::Escape)) && self.press.take().is_some()
                {
                    self.window.request_redraw();
                    return Ok(Some(Event::Selecting(None)));
                } else if self.modifiers.super_key()
                    && matches!(key,LogicalKey::Character(s) if s.eq_ignore_ascii_case("w")||s.eq_ignore_ascii_case("q"))
                {
                    return Ok(Some(Event::Close));
                } else if is_paste(key, self.modifiers) {
                    if let Ok(text) = arboard::Clipboard::new().and_then(|mut c| c.get_text()) {
                        return Ok(Some(Event::Key(Key::Paste(text))));
                    }
                } else {
                    if event.repeat
                        && let Some(k) = arrow(key)
                        && !self
                            .modifiers
                            .intersects(ModifiersState::CONTROL | ModifiersState::SUPER)
                    {
                        return Ok(Some(Event::Repeat(k)));
                    }
                    let text = if latin.is_some() {
                        None
                    } else {
                        event.text.as_deref()
                    };
                    return Ok(translate(key, text, self.modifiers).map(Event::Key));
                }
            }
            CursorMoved { position, .. } => {
                let point = [position.x, position.y];
                self.mouse = Some(point);
                if let Some(press) = self.press {
                    if matches!(press.target, Pointer::Slider(_)) {
                        return Ok(Some(Event::Selecting(Some((
                            press.start,
                            press.position(point),
                        )))));
                    }
                    if press.target == Pointer::Plot {
                        self.window.request_redraw();
                        return Ok(Some(Event::Selecting(press.selection(point, self.scale))));
                    }
                    return Ok(None);
                }
                return Ok(Some(Event::Hover(point)));
            }
            CursorLeft { .. } if self.press.is_none() => {
                self.mouse = None;
                return Ok(Some(Event::Leave));
            }
            MouseInput { button, state, .. } => {
                if let Some(point) = self.mouse {
                    let secondary = button == MouseButton::Right
                        || (cfg!(target_os = "macos")
                            && button == MouseButton::Left
                            && self.modifiers.control_key());
                    if state == ElementState::Pressed && secondary {
                        self.press = None;
                        return Ok(Some(Event::Context(point)));
                    }
                    if button == MouseButton::Left {
                        if state == ElementState::Pressed {
                            self.series_press = self.modifiers.shift_key();
                            let press = Press {
                                start: point,
                                target: self.pointer,
                            };
                            self.press = Some(press);
                            if matches!(press.target, Pointer::Slider(_)) {
                                return Ok(Some(Event::Selecting(Some((
                                    point,
                                    press.position(point),
                                )))));
                            }
                        } else if let Some(press) = self.press.take() {
                            let start = press.start;
                            if matches!(press.target, Pointer::Slider(_)) {
                                return Ok(Some(Event::Drag(start, press.position(point))));
                            }
                            if dragged(start, point, self.scale) {
                                if press.target != Pointer::Plot {
                                    return Ok(Some(Event::Hover(point)));
                                }
                                self.window.request_redraw();
                                return Ok(Some(Event::Drag(start, point)));
                            }
                            return Ok(Some(if self.series_press || self.modifiers.shift_key() {
                                Event::Series(point)
                            } else {
                                Event::Click(point)
                            }));
                        }
                    }
                }
            }
            MouseWheel { delta, .. } => {
                let dy = match delta {
                    MouseScrollDelta::LineDelta(_, dy) => f64::from(dy),
                    MouseScrollDelta::PixelDelta(p) => p.y / (40. * self.scale),
                };
                if dy != 0.
                    && let Some(pos) = self.mouse
                {
                    return Ok(Some(Event::Scroll(pos, dy)));
                }
            }
            _ => {}
        }
        Ok(None)
    }
}

fn is_paste(key: &LogicalKey, m: ModifiersState) -> bool {
    let paste_shortcut = if cfg!(target_os = "macos") {
        m.super_key()
    } else {
        m.control_key()
    };
    (paste_shortcut && matches!(key,LogicalKey::Character(s) if s.eq_ignore_ascii_case("v")))
        || (m.shift_key() && matches!(key, LogicalKey::Named(NamedKey::Insert)))
}
fn arrow(key: &LogicalKey) -> Option<Key> {
    match key {
        LogicalKey::Named(NamedKey::ArrowLeft) => Some(Key::Left),
        LogicalKey::Named(NamedKey::ArrowRight) => Some(Key::Right),
        LogicalKey::Named(NamedKey::ArrowUp) => Some(Key::Up),
        LogicalKey::Named(NamedKey::ArrowDown) => Some(Key::Down),
        _ => None,
    }
}

// 直接かな入力など、IME を無効にしても非英数を返す配列のための処理。
// 英数を返す国別配列や貼り付けた文字列は変換しない。
fn latin_key(key: &LogicalKey, physical: PhysicalKey, m: ModifiersState) -> Option<LogicalKey> {
    if matches!(key, LogicalKey::Named(_) | LogicalKey::Dead(_))
        || matches!(key, LogicalKey::Character(s) if s.is_ascii())
        || m.alt_key()
    {
        return None;
    }
    if let LogicalKey::Character(s) = key
        && let Some(c @ '！'..='～') = s.chars().next()
        && s.len() == c.len_utf8()
    {
        let ch = (c as u32 - 0xfee0) as u8 as char;
        return Some(LogicalKey::Character(ch.to_string().into()));
    }
    use KeyCode::*;
    let PhysicalKey::Code(k) = physical else {
        return None;
    };
    #[rustfmt::skip]
    const KEYS: &[KeyCode] = &[
        KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM,
        KeyN, KeyO, KeyP, KeyQ, KeyR, KeyS, KeyT, KeyU, KeyV, KeyW, KeyX, KeyY, KeyZ,
        Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9, Digit0,
        Minus, Equal, Comma, Period, Slash, Semicolon, BracketLeft, BracketRight,
    ];
    let keys: &[u8; KEYS.len()] = if m.shift_key() {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZ!@#$%^&*()_+<>?:{}"
    } else {
        b"abcdefghijklmnopqrstuvwxyz1234567890-=,./;[]"
    };
    let ch = keys[KEYS.iter().position(|&c| c == k)?] as char;
    Some(LogicalKey::Character(ch.to_string().into()))
}
fn translate(key: &LogicalKey, text: Option<&str>, m: ModifiersState) -> Option<Key> {
    use NamedKey as N;
    if m.super_key() {
        return None;
    }
    if m.control_key() && !m.alt_key() {
        return match key {
            LogicalKey::Character(s) if s.len() == 1 && s.as_bytes()[0].is_ascii_alphabetic() => {
                Some(Key::Ctrl((s.as_bytes()[0] as char).to_ascii_lowercase()))
            }
            _ => None,
        };
    }
    if let LogicalKey::Named(named) = key {
        let k = match named {
            N::ArrowLeft | N::ArrowRight | N::ArrowUp | N::ArrowDown => return arrow(key),
            N::Enter => Key::Enter,
            N::Tab if m.shift_key() => Key::BackTab,
            N::Tab => Key::Tab,
            N::Home => Key::Home,
            N::End => Key::End,
            N::Escape => Key::Esc,
            N::Backspace => Key::Backspace,
            N::Delete => Key::Delete,
            N::Space => Key::Char(' '),
            _ => return None,
        };
        return Some(k);
    }
    let s = text.or_else(|| match key {
        LogicalKey::Character(s) => Some(&**s),
        _ => None,
    })?;
    let mut chars = s.chars();
    let first = chars.next()?;
    if first.is_control() {
        return None;
    }
    Some(if chars.next().is_none() {
        Key::Char(first)
    } else {
        Key::Paste(s.into())
    })
}
fn dragged(a: Point, b: Point, scale: f64) -> bool {
    (a[0] - b[0]).hypot(a[1] - b[1]) > 5. * scale
}
#[cfg(any(not(target_os = "macos"), test))]
fn rectangle(pixels: &mut [u32], w: usize, a: Point, b: Point, scale: f64, colors: &Theme) {
    let h = pixels.len() / w;
    let lo = |i: usize, n| (a[i].min(b[i]).round() as usize).min(n - 1);
    let hi = |i: usize, n| (a[i].max(b[i]).round() as usize).min(n - 1);
    let (x0, x1, y0, y1) = (lo(0, w), hi(0, w), lo(1, h), hi(1, h));
    let width = (scale.ceil() as usize).max(1);
    for d in 0..2 * width {
        if x0 + d > x1 || y0 + d > y1 {
            break;
        }
        let color = pixel(if d < width {
            colors.accent
        } else {
            colors.canvas
        });
        for y in [y0 + d, y1 - d] {
            pixels[y * w + x0..=y * w + x1].fill(color)
        }
        for y in y0..=y1 {
            pixels[y * w + x0 + d] = color;
            pixels[y * w + x1 - d] = color;
        }
    }
}
