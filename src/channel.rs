//! 同じメッセージを手元ではチャネル、SSH では双方向ストリームで運ぶ。
use crate::{
    editor::Key,
    export::Save,
    ssh::Link,
    tty::Prompt,
    view::{Description, Frame, View},
};
use anyhow::{Context, Result, ensure};
use bincode::Options;
use crossbeam_channel::{Receiver, Sender, unbounded};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    io::{Read, Write},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    thread,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Directory {
    pub host: String,
    pub path: String,
    /// 現在のディレクトリからの名前と、ディレクトリかどうか。
    pub entries: Vec<(String, bool)>,
}

#[derive(Serialize, Deserialize, Debug)]
pub enum Request {
    Start(Vec<String>),
    Fetch(u64, View),
    /// 表示側で決めた色・風速の基準だけを、後続のコマや保存と共有する。
    Scale(View, Box<crate::engine::Bounds>),
    Warm(u64, View),
    Plot(u64, View, crate::render::Size, bool),
    Probe(u64, View, [usize; 2]),
    Cancel(u64),
    Refresh(u64, View),
    Prompt(Prompt),
    Remember(String, usize),
    Recall(usize, usize),
    Save(u64, View, Save),
    Exit,
    Choices(u64, String),
    Open(u64, Vec<String>),
    Extend(u64, Vec<String>),
    Precompute(u64, View),
    Language(bool),
    Reproduce(u64, View, u64),
    /// SSH 経由で近傍の格子を先に転送する。サーバーで外部通信は行わない。
    Cached(u64, View, crate::render::Size),
    /// None は保存を伴わない、別ウィンドウでの変更の再確認。
    CacheLimit(Option<u64>),
    /// データを開いた側での実行。番号、コマンド、図からの入力か。
    Shell(u64, String, bool),
    StopShell(u64),
    ListDir(u64, String),
    /// ローカルの読み書きで検出した切断。相手側からは送れない。
    #[serde(skip)]
    Disconnected(String),
}
#[derive(Serialize, Deserialize, Debug)]
pub enum Reply {
    Ready(Arc<Description>, crate::cloud::CachePolicy),
    Frame(u64, Arc<Frame>, bool),
    /// 全格子を送るときは単位変換を一度だけ受信側で行い、原値も再利用する。
    Source(u64, Arc<Frame>),
    Plot(u64, Box<crate::stream::Packet>, bool),
    Probe(u64, Option<Box<crate::stream::Tile>>),
    Key(Key),
    History(Option<String>),
    /// 要求番号、今回の処理での位置（0 起算）、処理件数。
    Progress(u64, usize, usize),
    Notice(String),
    Saved(u64, String),
    Exists(u64, std::path::PathBuf),
    Need(u64, usize),
    Error(u64, String),
    End(String),
    Choices(u64, String, Vec<String>),
    Opened(u64, Arc<Description>),
    Prepared(u64),
    WarmFailed(u64, Box<View>),
    NotCached(u64, Box<View>),
    Retained(u64, Box<View>),
    CacheChanged(crate::cloud::CachePolicy),
    CacheStatus(crate::cloud::CachePolicy),
    Shell(u64, Result<String, String>),
    Directory(u64, Result<Directory, String>),
    /// 時間のかかった要求の読み取りが終わり、表示側への送信を始める。
    Transferring(u64),
}

pub struct Endpoint<T, R> {
    pub(crate) generation: Arc<AtomicU64>,
    pub tx: Sender<T>,
    pub rx: Receiver<R>,
    local: Option<LocalReader>,
}
pub type Client = Endpoint<Request, Reply>;
pub type Server = Endpoint<Reply, Request>;

// 起動中の中止やエラーでも、HDF5 の終了処理より先に読み取りを終える。
// SSH の送受信や画面用の画像作成はここで待たない。
struct LocalReader {
    stop: Sender<Request>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Drop for LocalReader {
    fn drop(&mut self) {
        let _ = self.stop.send(Request::Exit);
        if let Some(reader) = self.thread.take() {
            let _ = reader.join();
        }
    }
}

impl Client {
    pub(crate) fn attach_reader(&mut self, reader: thread::JoinHandle<()>) {
        self.local = Some(LocalReader {
            stop: self.tx.clone(),
            thread: Some(reader),
        });
    }
}

pub fn pair() -> (Client, Server) {
    let (tx, rx) = unbounded();
    let (tx2, rx2) = unbounded();
    (
        Client {
            tx,
            rx: rx2,
            generation: Arc::default(),
            local: None,
        },
        Server {
            tx: tx2,
            rx,
            generation: Arc::default(),
            local: None,
        },
    )
}

static RECEIVED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub(crate) fn bytes_received() -> u64 {
    RECEIVED.load(std::sync::atomic::Ordering::Relaxed)
}
const MAGIC: &[u8; 8] = b"VL\x05.4\r\n\0";
const SHUFFLED: u32 = 1 << 31;
const LIMIT: usize = 384 * 1024 * 1024;
// 格子値は f32 なので、4バイトごとに同じ桁を集めると、隣接点で共通の上位バイトが続く。
// 作業領域が増えすぎないようにし、送受信とも展開後の長さで判定する。
const SHUFFLE: std::ops::RangeInclusive<usize> = 4096..=64 * 1024 * 1024;
// バイト順を4レーンに分ける。先頭が格子点の先頭とは限らないので、余りは元の位置に残す。
fn shuffle(data: &[u8]) -> Vec<u8> {
    let n = data.len() / 4;
    let mut out = vec![0; data.len()];
    let (lo, hi) = out[..4 * n].split_at_mut(2 * n);
    let ((a, b), (c, d)) = (lo.split_at_mut(n), hi.split_at_mut(n));
    for (i, x) in data.as_chunks::<4>().0.iter().enumerate() {
        a[i] = x[0];
        b[i] = x[1];
        c[i] = x[2];
        d[i] = x[3];
    }
    out[4 * n..].copy_from_slice(&data[4 * n..]);
    out
}
fn unshuffle(data: &[u8]) -> Vec<u8> {
    let n = data.len() / 4;
    let mut out = vec![0; data.len()];
    let (lo, hi) = data[..4 * n].split_at(2 * n);
    let ((a, b), (c, d)) = (lo.split_at(n), hi.split_at(n));
    for (i, x) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        x.copy_from_slice(&[a[i], b[i], c[i], d[i]]);
    }
    out[4 * n..].copy_from_slice(&data[4 * n..]);
    out
}

fn codec() -> impl Options {
    bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .with_limit(LIMIT as u64)
        .reject_trailing_bytes()
}
fn send<W: Write, T: Serialize>(out: &mut W, v: &T, numeric: bool) -> Result<()> {
    let data = codec().serialize(v)?;
    ensure!(data.len() <= LIMIT, "送信する面が大きすぎます");
    let permute = numeric && SHUFFLE.contains(&data.len());
    let pack = if permute {
        lz4_flex::compress(&shuffle(&data))
    } else if data.len() >= 4096 {
        lz4_flex::compress(&data)
    } else {
        vec![]
    };
    let payload = if !pack.is_empty() && pack.len() < data.len() {
        &pack
    } else {
        &data
    };
    // 矢印や先読み要求では、ヘッダーと本体を同じ書き込みで渡す。
    let mut header = [0_u8; 16 + 1024];
    header[..8].copy_from_slice(MAGIC);
    header[8..12].copy_from_slice(&(data.len() as u32).to_le_bytes());
    let mut code = payload.len() as u32;
    if permute && payload.len() < data.len() {
        code |= SHUFFLED;
    }
    header[12..16].copy_from_slice(&code.to_le_bytes());
    if payload.len() <= 1024 {
        header[16..16 + payload.len()].copy_from_slice(payload);
        out.write_all(&header[..16 + payload.len()])?;
    } else {
        out.write_all(&header[..16])?;
        out.write_all(payload)?;
    }
    out.flush()?;
    Ok(())
}
fn receive<T: DeserializeOwned>(input: &mut impl Read) -> Result<T> {
    let mut header = [0_u8; 16];
    input.read_exact(&mut header).context("接続が閉じました")?;
    ensure!(
        &header[..8] == MAGIC,
        "相手側の Viloka の版、またはログイン時の標準出力を確認してください"
    );
    let len = u32::from_le_bytes(header[8..12].try_into().unwrap()) as usize;
    let code = u32::from_le_bytes(header[12..].try_into().unwrap());
    let packed = (code & !SHUFFLED) as usize;
    let permute = code & SHUFFLED != 0;
    ensure!(
        packed > 0
            && len >= packed
            && len <= LIMIT
            && (!permute || (packed < len && SHUFFLE.contains(&len))),
        "通信データの長さが不正です"
    );
    let mut buf = vec![0u8; packed];
    input.read_exact(&mut buf)?;
    RECEIVED.fetch_add((16 + packed) as u64, std::sync::atomic::Ordering::Relaxed);
    if packed != len {
        buf = lz4_flex::decompress(&buf, len)?;
        ensure!(buf.len() == len, "展開サイズが一致しません");
        if permute {
            buf = unshuffle(&buf);
        }
    }
    Ok(codec().deserialize(&buf)?)
}

/// 受信と復元は同じワーカーで行い、入力スレッドで大きな面を展開しない。
pub trait Message: Serialize + DeserializeOwned + Send + 'static {
    fn numeric(&self) -> bool {
        false
    }
    fn obsolete(&self, _generation: u64) -> bool {
        false
    }

    fn unpack(self) -> Self {
        self
    }
}
impl Message for Request {}
impl Message for Reply {
    fn obsolete(&self, generation: u64) -> bool {
        matches!(self, Self::Plot(id, _, true) | Self::Frame(id, _, true) if *id < generation)
    }
    fn numeric(&self) -> bool {
        // 連長圧縮した画素列は隣の列と比較できる並びのまま LZ4 に渡す。
        match self {
            Self::Plot(_, packet, _) => !packet.has_raster(),
            Self::Probe(..)
            | Self::Frame(..)
            | Self::Source(..)
            | Self::Ready(..)
            | Self::Opened(..) => true,
            _ => false,
        }
    }

    fn unpack(self) -> Self {
        if let Self::Plot(id, packet, warm) = self {
            match packet.decode() {
                Ok(frame) => Self::Frame(id, Arc::new(frame), warm),
                Err(e) => Self::Error(id, e.to_string()),
            }
        } else {
            self
        }
    }
}

pub fn remote<T, R>(link: Link, on_error: fn(String) -> R) -> Endpoint<T, R>
where
    T: Message,
    R: Message,
{
    let (tx, pending) = crossbeam_channel::bounded::<T>(32);
    let (output, rx) = crossbeam_channel::bounded(64);
    let fault = output.clone();
    let generation = Arc::new(AtomicU64::new(0));
    let latest = generation.clone();
    let Link {
        mut reader,
        mut writer,
    } = link;
    thread::spawn(move || {
        crate::runtime::interactive(false);
        for v in pending {
            // 通信の滞留中に別の図へ移った場合、古い先読みは圧縮・転送しない。
            if v.obsolete(latest.load(Ordering::Acquire)) {
                continue;
            }
            if let Err(e) = send(&mut writer, &v, v.numeric()) {
                let _ = fault.send(on_error(format!("{e:#}")));
                break;
            }
        }
    });
    thread::spawn(move || {
        crate::runtime::interactive(false);
        loop {
            match receive::<R>(&mut reader) {
                Ok(v) => {
                    if output.send(v.unpack()).is_err() {
                        break;
                    }
                    crate::app::wake();
                }
                Err(e) => {
                    let _ = output.send(on_error(format!("{e:#}")));
                    break;
                }
            }
        }
    });
    Endpoint {
        tx,
        rx,
        generation,
        local: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelling_during_startup_joins_the_local_reader() {
        let (mut client, server) = pair();
        let (done, ended) = crossbeam_channel::bounded(1);
        client.attach_reader(thread::spawn(move || {
            if matches!(
                server.rx.recv_timeout(std::time::Duration::from_secs(1)),
                Ok(Request::Exit)
            ) {
                done.send(()).unwrap();
            }
        }));
        drop(client);
        assert!(ended.try_recv().is_ok());
    }

    #[test]
    fn ssh_writer_discards_only_superseded_prefetch() -> Result<()> {
        use std::os::unix::net::UnixStream;
        let (wire, mut other) = UnixStream::pair()?;
        other.set_read_timeout(Some(std::time::Duration::from_secs(3)))?;
        let server: Server = remote(
            Link {
                reader: Box::new(wire.try_clone()?),
                writer: Box::new(wire),
            },
            Request::Disconnected,
        );
        server.generation.store(2, Ordering::Release);
        let f = Arc::new(Frame::default());
        server.tx.send(Reply::Frame(1, f.clone(), true))?;
        server.tx.send(Reply::Key(Key::Right))?;
        server.tx.send(Reply::Frame(2, f, true))?;
        assert!(matches!(
            receive::<Reply>(&mut other)?,
            Reply::Key(Key::Right)
        ));
        assert!(matches!(
            receive::<Reply>(&mut other)?,
            Reply::Frame(2, _, true)
        ));
        Ok(())
    }

    #[test]
    fn wire_keeps_every_bit_and_unaligned_tail() {
        for n in 4095..4100 {
            let bytes: Vec<_> = (0..n).map(|i| (i * 83) as u8).collect();
            assert_eq!(unshuffle(&shuffle(&bytes)), bytes);
            for numeric in [false, true] {
                let mut packed = vec![];
                send(&mut packed, &bytes, numeric).unwrap();
                assert_eq!(receive::<Vec<u8>>(&mut &packed[..]).unwrap(), bytes);
            }
        }
    }
    #[test]
    fn wire_frames() {
        let mut data = vec![];
        send(&mut data, &Request::Start(vec!["気温.nc".into()]), false).unwrap();
        send(&mut data, &Request::Remember("abc".repeat(6000), 0), false).unwrap();
        for truncated in [0, 8, 15, 20] {
            assert!(receive::<Request>(&mut &data[..truncated]).is_err());
        }
        let mut reader = data.as_slice();
        assert!(
            matches!(receive::<Request>(&mut reader).unwrap(),Request::Start(a) if a==["気温.nc"])
        );
        assert!(
            matches!(receive::<Request>(&mut reader).unwrap(),Request::Remember(a,0) if a.len()==18000)
        );
        assert_eq!(reader.len(), 0);
        data[2] = 9;
        assert!(receive::<Request>(&mut &data[..]).is_err());
    }
}
