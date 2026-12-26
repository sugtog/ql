//! 端末の対話行。描画と履歴は標準エラーだけに送り、標準出力は通信にも使えるようにする。
use crate::editor::Key;
use anyhow::{Result, ensure};
use crossterm::{
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEventKind,
        KeyModifiers,
    },
    execute, terminal,
};
use std::{
    io::{self, IsTerminal, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

mod screen;
use screen::Screen;

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RowHint {
    pub group: String,
    pub key: String,
    pub branch: bool,
    pub detail: String,
    /// 詳細の変数名の行だけを書体の対象にする。単位・ファイル名・説明文は通常書体。
    #[serde(skip)]
    pub variable: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Prompt {
    pub status: String,
    pub line: String,
    /// UTF-8 のバイト位置。表示時に文字幅に応じて端末上の桁へ直す。
    pub cursor: usize,
    pub note: String,
    pub error: bool,
    pub menu: Vec<String>,
    /// 祖先のパネル名。現在のパネル名は status に入る。
    pub trail: Vec<String>,
    /// menu に対応した見出しや操作の案内。装飾がなければ空。
    pub rows: Vec<RowHint>,
    /// パラメータ一覧とは独立した下部の決定操作（主に layers）。
    pub footer: Option<String>,
    #[serde(skip)]
    pub filter_hint: String,
    /// 長い座標列を抜粋したときの先頭位置と全件数。
    #[serde(skip)]
    pub page: Option<(usize, usize)>,
    /// 詳細画面の変数タブ。端末には選択中の変数の行と操作案内だけを送る。
    #[serde(skip)]
    pub details: Option<(Vec<String>, usize)>,
    /// 画面上でカーソルを動かしても、一覧の先頭行は表示範囲内で固定する。
    #[serde(skip)]
    pub menu_start: Option<usize>,
    /// 配色の候補を試す間にも見せるカラーバーの上端（論理ピクセル）。
    #[serde(skip)]
    pub legend_top: Option<u32>,
    pub selected: usize,
    /// 選択行の配色は図を表示する側で決め、端末の背景自体は変えない。
    pub dark: bool,
    /// 画面用の数式書体。SSH 先の端末へは送り返さない。
    #[serde(skip)]
    pub symbols: Vec<String>,
    #[serde(skip)]
    pub note_italic: Vec<std::ops::Range<usize>>,
    /// この更新で受理した1行だけをスクロールバックに残す。
    pub accepted: Option<String>,
    /// 端末で入力したシェルコマンドの出力。再描画時には繰り返さない。
    pub shell_output: Option<String>,
}

pub fn interactive() -> bool {
    io::stdin().is_terminal() && io::stderr().is_terminal()
}

pub struct Terminal {
    screen: Arc<Mutex<Screen>>,
    stop: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
}

struct RawMode;
impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = execute!(io::stderr(), DisableBracketedPaste);
        let _ = terminal::disable_raw_mode();
        let _ = writeln!(io::stderr());
    }
}

impl Terminal {
    pub fn interactive() -> bool {
        interactive()
    }

    pub fn start(on_key: impl Fn(Key) + Send + 'static) -> Result<Self> {
        ensure!(interactive(), "対話操作には端末が必要です");
        // 起動直前に端末が確定した行では CR が LF になっている。raw へ切り替えて
        // から読み出すことで、複数行を取りこぼさず通常のキー処理に渡せる。
        let mut pending: libc::c_int = 0;
        // SAFETY: FIONREAD は有効な c_int 1 個へ読み取り可能なバイト数を書き込む。
        let canonical = unsafe { libc::ioctl(libc::STDIN_FILENO, libc::FIONREAD, &mut pending) }
            == 0
            && pending > 0;
        terminal::enable_raw_mode()?;
        let raw = RawMode;
        if canonical {
            while event_ready()? {
                if let Some(key) = translate(event::read()?) {
                    on_key(if key == Key::Ctrl('j') {
                        Key::Enter
                    } else {
                        key
                    });
                }
            }
        }
        execute!(io::stderr(), EnableBracketedPaste)?;
        let screen = Arc::new(Mutex::new(Screen::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let display = screen.clone();
        let stopped = stop.clone();
        let reader = thread::Builder::new()
            .name("viloka-tty".into())
            .spawn(move || {
                // 初期化失敗時、読取エラー時、panic 時にも同じ手順で端末を戻す。
                let _guard = raw;
                if read_events(&stopped, &display, &on_key).is_err()
                    && !stopped.load(Ordering::Relaxed)
                {
                    on_key(Key::Ctrl('d'));
                }
            })?;
        Ok(Self {
            screen,
            stop,
            reader: Some(reader),
        })
    }

    pub fn draw(&mut self, prompt: &Prompt) -> Result<()> {
        let size = output_size();
        self.screen
            .lock()
            .unwrap()
            .draw(io::stderr().lock(), prompt, size)?;
        Ok(())
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

// 状態行の出力先は常に stderr。stdout がパイプで制御端末もない場合に
// terminal::size() で毎コマ tput を2回起動するのを避ける。
fn output_size() -> (u16, u16) {
    let mut size = std::mem::MaybeUninit::<libc::winsize>::uninit();
    // SAFETY: TIOCGWINSZ が成功した場合に限り、書き込まれた winsize を使う。
    unsafe {
        if libc::ioctl(libc::STDERR_FILENO, libc::TIOCGWINSZ, size.as_mut_ptr()) == 0 {
            let s = size.assume_init();
            dimensions((s.ws_col, s.ws_row))
        } else {
            (80, 24)
        }
    }
}

fn dimensions(size: (u16, u16)) -> (u16, u16) {
    match size {
        (0, _) | (_, 0) => (80, 24),
        _ => size,
    }
}

// UTF-8 や矢印キーが通信途中で途切れた場合にも、図を閉じたら読み取りを終了できるようにする。
// crossterm は途中のバイト列に続く read で待つため、poll 中だけ非ブロッキングにする。
fn event_ready() -> io::Result<bool> {
    struct Restore(i32);
    impl Drop for Restore {
        fn drop(&mut self) {
            // SAFETY: 同じ標準入力から直前に取得したフラグを復元する。
            unsafe { libc::fcntl(libc::STDIN_FILENO, libc::F_SETFL, self.0) };
        }
    }
    // 標準入力と標準エラーが同じ端末を共有する場合、描画中はフラグを変えない。
    let _stderr = io::stderr().lock();
    // SAFETY: 標準入力の状態を整数値で取得・変更する。所有権は移さない。
    let flags = unsafe { libc::fcntl(libc::STDIN_FILENO, libc::F_GETFL) };
    if flags < 0
        || unsafe { libc::fcntl(libc::STDIN_FILENO, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
    {
        return Err(io::Error::last_os_error());
    }
    let _restore = Restore(flags);
    event::poll(Duration::ZERO)
}

fn read_events(stop: &AtomicBool, screen: &Mutex<Screen>, on_key: impl Fn(Key)) -> io::Result<()> {
    // SSH の切断時は、閉じられた端末を crossterm にもう一度読ませない。
    let mut tty = libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    };
    let mut wait = 0;
    while !stop.load(Ordering::Relaxed) {
        // SAFETY: tty は呼出中ずっと有効な1件の pollfd。
        let state = unsafe { libc::poll(&mut tty, 1, wait) };
        if state < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        if tty.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if stop.load(Ordering::Relaxed) {
            break;
        }
        // 1回の read に複数の入力が含まれている場合は、残りを待たずに渡す。
        if !event_ready()? {
            wait = 30;
            continue;
        }
        wait = 0;
        match event::read()? {
            Event::Resize(cols, rows) => screen
                .lock()
                .unwrap()
                .resize(io::stderr().lock(), dimensions((cols, rows)))?,
            event => {
                if let Some(k) = translate(event) {
                    on_key(k);
                }
            }
        }
    }
    Ok(())
}

fn translate(event: Event) -> Option<Key> {
    let event = match event {
        Event::Paste(s) => return Some(Key::Paste(s)),
        Event::Key(k) if k.kind != KeyEventKind::Release => k,
        _ => return None,
    };
    let mods = event.modifiers;
    if mods.intersects(
        KeyModifiers::ALT | KeyModifiers::META | KeyModifiers::SUPER | KeyModifiers::HYPER,
    ) {
        return None;
    }
    let k = match event.code {
        KeyCode::Char(c) if mods.contains(KeyModifiers::CONTROL) => match c.to_ascii_lowercase() {
            'm' => Key::Enter,
            k => Key::Ctrl(k),
        },
        KeyCode::Char(c) => Key::Char(c),
        KeyCode::Tab if mods.contains(KeyModifiers::SHIFT) => Key::BackTab,
        KeyCode::BackTab => Key::BackTab,
        KeyCode::Tab => Key::Tab,
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Delete => Key::Delete,
        KeyCode::Enter => Key::Enter,
        KeyCode::Esc => Key::Esc,
        _ => return None,
    };
    if event.kind == KeyEventKind::Repeat
        && matches!(k, Key::Char(' ' | 'q' | 'c' | 'C' | 'a' | 's') | Key::Enter)
    {
        return None;
    }
    Some(k)
}

#[cfg(test)]
mod tests;
