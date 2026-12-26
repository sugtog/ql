//! 索引を作成中も端末と図の両方で指示を受け取り、座標の確定後に解釈する。
use super::*;
use crossbeam_channel::RecvTimeoutError;

struct Opening {
    client: Client,
    login: bool,
    terminal: Option<tty::Terminal>,
    keys: Receiver<Key>,
    config: Config,
    queued: VecDeque<(Key, usize)>,
    notice: String,
    start: Instant,
    announced: bool,
    ready: Option<Duration>,
    resize: Option<Event>,
    dark: bool,
    focused: bool,
}
enum State {
    Loading,
    Cancel,
    Ready(Arc<Description>, crate::cloud::CachePolicy),
}

impl Opening {
    fn new(client: Client, login: bool, config: Config) -> Result<Self> {
        let start = Instant::now();
        if login {
            client.tx.send(Request::Language(config.language == "en"))?;
        }
        let (tx, keys) = unbounded();
        let terminal = if !login && tty::interactive() {
            Some(tty::Terminal::start(move |k| {
                let _ = tx.send(k);
                wake();
            })?)
        } else {
            None
        };
        Ok(Self {
            client,
            login,
            terminal,
            keys,
            config,
            queued: VecDeque::new(),
            notice: String::new(),
            start,
            announced: false,
            ready: None,
            resize: None,
            dark: false,
            focused: true,
        })
    }
    fn poll(&mut self, wait: Duration) -> Result<State> {
        self.queued.extend(self.keys.try_iter().map(|k| (k, 0)));
        let mut state = State::Loading;
        let mut timeout = wait;
        loop {
            match self.client.rx.recv_timeout(timeout) {
                Ok(Reply::Ready(info, cache)) => {
                    state = State::Ready(info, cache);
                    break;
                }
                Ok(Reply::Notice(s)) => self.notice = s,
                Ok(Reply::Key(k)) if self.login => self.queued.push_back((k, 0)),
                Ok(Reply::End(s)) => {
                    let _ = self.client.tx.send(Request::Exit);
                    if s.starts_with("接続が閉じました") {
                        anyhow::bail!(
                            "{s}\n相手側の Viloka の版、またはログイン時の標準出力を確認してください"
                        )
                    }
                    anyhow::bail!("{s}")
                }
                Err(RecvTimeoutError::Disconnected) => anyhow::bail!("接続が閉じました"),
                Err(RecvTimeoutError::Timeout) => break,
                _ => {}
            }
            timeout = Duration::ZERO;
        }
        if self.queued.iter().any(|(k, _)| *k == Key::Ctrl('c'))
            || self
                .queued
                .front()
                .is_some_and(|(k, _)| matches!(k, Key::Char('q') | Key::Esc))
        {
            let _ = self.client.tx.send(Request::Exit);
            return Ok(State::Cancel);
        }
        // まだ Control がない間も、窓の外観は先に更新する。保存と履歴は通常の入力で行う。
        if let Some((_, Operation::Theme(theme))) = shortcuts::appearance(&self.queued) {
            self.config.theme = theme;
        }
        // 最初の待ち時間を過ぎたら、窓の初期化で端末の通知が遅れる前に返す。
        if matches!(state, State::Loading) && !self.announced {
            let p = Prompt {
                note: self.message(),
                ..Default::default()
            };
            if self.login {
                self.client.tx.send(Request::Prompt(p))?
            } else if let Some(term) = &mut self.terminal {
                term.draw(&p)?
            }
            self.announced = true;
        }
        Ok(state)
    }
    fn message(&self) -> String {
        tr(
            self.config.language == "en",
            "入力ファイルを確認中: Ctrl+C で中止",
            "Reading metadata: Ctrl+C to cancel",
        )
    }
    fn finish(mut self, info: Arc<Description>, cache: crate::cloud::CachePolicy) -> Result<App> {
        ensure!(
            !info.fields.is_empty()
                || matches!(&info.inventory, crate::catalog::Inventory::Dataset{vars,..} if !vars.is_empty()),
            "表示できる変数がありません"
        );
        let history = if self.login {
            History::remote()
        } else {
            config::history_file()
                .context("履歴ファイルを指定できません")
                .and_then(History::load)
                .unwrap_or_else(|e| {
                    self.notice = e.to_string();
                    History::default()
                })
        };
        let mut c = Control::new(info, self.config, history);
        c.cache = cache;
        c.notice = control::diagnostic(c.english(), &self.notice);
        let mut app = App::new(
            self.client,
            self.login,
            self.terminal,
            self.keys,
            c,
            self.start,
        )?;
        app.queued = self.queued;
        app.screen.system_dark = self.dark;
        app.screen.dark = app.c.config.theme.is_dark(self.dark);
        app.screen.focused = self.focused;
        app.ready = self.ready;
        app.prompt()?;
        Ok(app)
    }
    fn input(&mut self, e: Event) {
        match e {
            Event::Key(k) => self.queued.push_back((k, 1)),
            Event::Close => self.queued.push_back((Key::Ctrl('c'), 1)),
            Event::Focus(f) => self.focused = f,
            Event::Dark(d) => self.dark = d,
            Event::Resize { .. } => {
                self.ready.get_or_insert_with(|| self.start.elapsed());
                self.resize = Some(e);
            }
            _ => {}
        }
    }
}

/// login は SSH ログイン先ですでに端末を確保した場合のみ。
pub fn run(client: Client, login: bool) -> Result<()> {
    let mut opening = Opening::new(client, login, Config::load()?)?;
    let headless = std::env::var_os("VILOKA_HEADLESS").is_some();
    // 入力エラーや小さなファイルでは空の窓を一瞬だけ開くことを防ぐ。
    loop {
        match opening.poll(Duration::from_millis(25))? {
            State::Ready(info, cache) => {
                let mut app = opening.finish(info, cache)?;
                return if headless {
                    app.headless()
                } else {
                    app.start_window()
                };
            }
            State::Cancel => return Ok(()),
            State::Loading if !headless => break,
            State::Loading => {}
        }
    }
    let alt_icon = opening.config.alt_icon;
    let mut pending = Some(opening);
    let mut started: Option<App> = None;
    window::run("Viloka", alt_icon, move |e| {
        if let Some(app) = &mut started {
            return app.event(e);
        }
        #[cfg(target_os = "macos")]
        if matches!(e, Event::Prepare { .. }) {
            return Ok(Response::default());
        }
        let opening = pending.as_mut().unwrap();
        opening.input(e);
        match opening.poll(Duration::ZERO)? {
            State::Ready(info, cache) => {
                let resize = opening.resize.take();
                let mut app = pending.take().unwrap().finish(info, cache)?;
                let reply = app.event(resize.unwrap_or(Event::Tick))?;
                started = Some(app);
                Ok(reply)
            }
            State::Cancel => Ok(Response {
                close: true,
                ..Default::default()
            }),
            State::Loading => Ok(Response {
                theme: Some(opening.config.theme),
                title: opening
                    .announced
                    .then(|| format!("Viloka — {}", opening.message())),
                active: true,
                next_tick: Some(Duration::from_millis(7)),
                ..Default::default()
            }),
        }
    })
}

impl App {
    /// OS が窓を作っている間も端末の変数選択を受け、最初の取得を始める。
    /// 手元の取得済みの面は窓の作成と並行して描ける。SSH の表示用格子は実寸を待つ。
    fn start_window(mut self) -> Result<()> {
        let alt_icon = self.c.config.alt_icon;
        if self.c.info.remote || self.c.chosen || self.terminal.is_none() {
            if !self.c.info.remote {
                self.request(false)?;
            }
            return window::run("Viloka", alt_icon, move |e| self.event(e));
        }
        std::thread::scope(|scope| {
            let (stop, ready) = crossbeam_channel::bounded::<()>(0);
            let task = std::thread::Builder::new()
                .name("viloka-start".into())
                .spawn_scoped(scope, move || self.first_choice(ready))?;
            let mut pending = Some((stop, task));
            let mut running: Option<Self> = None;
            window::run("Viloka", alt_icon, move |e| {
                // 選択中の端末は窓ができるまで待ち受けを続ける。
                #[cfg(target_os = "macos")]
                if matches!(e, Event::Prepare { .. })
                    && pending
                        .as_ref()
                        .is_some_and(|(_, task)| !task.is_finished())
                {
                    return Ok(Response::default());
                }
                if let Some((stop, task)) = pending.take() {
                    drop(stop);
                    running = Some(
                        task.join()
                            .map_err(|_| anyhow::anyhow!("初期化を中断しました"))??,
                    );
                }
                running.as_mut().unwrap().event(e)
            })
        })
    }

    fn first_choice(mut self, ready: Receiver<()>) -> Result<Self> {
        while !self.c.chosen && !self.closed && !self.busy {
            if self.queued.is_empty() {
                crossbeam_channel::select_biased! {
                    recv(ready) -> _ => break,
                    recv(self.keys) -> key => match key {
                        Ok(k) => self.queued.push_back((k, 0)),
                        Err(_) => break,
                    }
                }
            }
            self.read_keys()?;
            self.prompt()?;
            if !self.queued.is_empty() {
                break;
            }
        }
        // 最初の窓の作成に時間が掛かっても端末に取得中の時刻を示す。
        // 描画側で寸法が判明したら直ちに引き渡す。
        if self.busy
            && self.c.chosen
            && self.c.cloud()
            && !self.closed
            && matches!(
                ready.recv_deadline(self.requested + Duration::from_millis(40)),
                Err(RecvTimeoutError::Timeout)
            )
        {
            self.loading_notice();
            self.prompt()?;
        }
        Ok(self)
    }
}

#[cfg(test)]
#[test]
fn metadata_notice_is_sent_once_before_window_initialization() -> Result<()> {
    let (client, server) = crate::channel::pair();
    let mut opening = Opening::new(client, true, Config::default())?;
    assert!(matches!(server.rx.try_recv()?, Request::Language(_)));
    // 窓ができるまで次の呼び出しがない。最初の待機終了時点ですでに通知が必要。
    assert!(matches!(opening.poll(Duration::ZERO)?, State::Loading));
    assert!(matches!(server.rx.try_recv()?, Request::Prompt(p) if !p.note.is_empty()));
    assert!(matches!(opening.poll(Duration::ZERO)?, State::Loading));
    assert!(server.rx.is_empty());
    Ok(())
}
