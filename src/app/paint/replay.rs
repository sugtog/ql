//! 時刻を往復するたびに海岸線や文字まで描き直さない。保存処理には使わない。
use super::*;
use rayon::prelude::*;
use std::sync::Weak;

// 2200 × 1400 の32ビット画面は約12 MiB。短い帯に分けて並列に可逆圧縮する。
const CHUNK: usize = 64 * 1024;
const LIMIT: usize = 160 * 1024 * 1024;

struct Key {
    dark: bool,
    size: Size,
    view: View,
    layout: Layout,
    info: Weak<Description>,
    values: Vec<Weak<Vec<f32>>>,
}

impl Key {
    fn new(pic: &Painting) -> Self {
        Self {
            dark: pic.dark,
            size: pic.size,
            view: pic.frame.view.clone(),
            layout: pic.layout.clone(),
            info: Arc::downgrade(&pic.info),
            values: pic
                .frame
                .layers
                .iter()
                .map(|l| Arc::downgrade(&l.values))
                .collect(),
        }
    }
    fn matches(&self, job: &Job) -> bool {
        let f = &job.frame;
        self.dark == job.dark
            && self.size == job.size
            && self.view.t == f.view.t
            && self.view.z == f.view.z
            && self.view == f.view
            // 再読込や再集計では、同じ時刻・変数名でも元の配列と別物になる。
            && self.info.as_ptr() == Arc::as_ptr(&job.info)
            && self.values.len() == f.layers.len()
            && self.values.iter().zip(&f.layers)
                .all(|(old, layer)| old.as_ptr() == Arc::as_ptr(&layer.values))
    }
    fn expired(&self) -> bool {
        self.info.strong_count() == 0 || self.values.iter().any(|v| v.strong_count() == 0)
    }
}

struct Entry {
    key: Key,
    bands: Vec<Vec<u8>>,
    bytes: usize,
}

struct Ready {
    key: Key,
    image: Arc<ImageSurfaceDataOwned>,
    fresh: bool,
}

#[derive(Default)]
pub(super) struct Replay {
    entries: VecDeque<Entry>,
    bytes: usize,
    ready: VecDeque<Ready>,
}

impl Replay {
    pub fn waiting(&self, job: &Job) -> bool {
        self.ready.iter().any(|entry| entry.key.matches(job))
    }

    pub fn prepare(&mut self, pic: Painting, fresh: bool) {
        // 前・現在・次を共有し、折り返した最初のコマを描き直さずに渡す。
        // 大画面では従来どおり先読み分だけを残す。
        let count = if pic.image.len() <= 16 * 1024 * 1024 {
            3
        } else {
            2
        };
        while self.ready.len() >= count {
            self.ready.pop_front();
        }
        self.ready.push_back(Ready {
            key: Key::new(&pic),
            image: pic.image,
            fresh,
        });
    }

    pub fn get(
        &mut self,
        job: &Job,
        fresh: &mut bool,
    ) -> Result<Option<(Arc<ImageSurfaceDataOwned>, Layout)>> {
        if let Some(i) = self.ready.iter().position(|entry| entry.key.matches(job)) {
            let mut ready = self.ready.remove(i).unwrap();
            *fresh = std::mem::take(&mut ready.fresh);
            if ready.image.len() <= 16 * 1024 * 1024 {
                let hit = (ready.image.clone(), ready.key.layout.clone());
                self.ready.push_back(ready);
                return Ok(Some(hit));
            }
            return Ok(Some((ready.image, ready.key.layout)));
        }
        *fresh = false;
        let Some(i) = self
            .entries
            .iter()
            .rposition(|entry| entry.key.matches(job))
        else {
            return Ok(None);
        };
        let entry = &self.entries[i];
        let mut image = screen_image(entry.key.size.width, entry.key.size.height)?.take_data()?;
        let decode = |(dst, src): (&mut [u8], &Vec<u8>)| -> Result<()> {
            ensure!(
                lz4_flex::decompress_into(src, dst)? == dst.len(),
                "再生用の画素数が一致しません"
            );
            Ok(())
        };
        // 連続再生で余裕がある時に限り、短い展開のたびに全コアを起こさない。
        if job.paced && image.len() <= 16 * 1024 * 1024 {
            image
                .chunks_mut(CHUNK)
                .zip(&entry.bands)
                .try_for_each(decode)?;
        } else {
            image
                .par_chunks_mut(CHUNK)
                .zip(&entry.bands)
                .try_for_each(decode)?;
        }
        let entry = self.entries.remove(i).unwrap();
        let layout = entry.key.layout.clone();
        self.entries.push_back(entry);
        Ok(Some((Arc::new(image), layout)))
    }

    pub fn add(&mut self, pic: &Painting) {
        let bands: Vec<_> = pic
            .image
            .par_chunks(CHUNK)
            .map(lz4_flex::compress)
            .collect();
        let bytes = bands.iter().map(Vec::capacity).sum::<usize>() + size_of_val(&bands[..]);
        if bytes > LIMIT {
            return;
        }
        // 大きな格子で元の数値が先に破棄されたら、使えない画像を溜めない。
        while self.entries.len() >= 512
            || self.bytes + bytes > LIMIT
            || self.entries.front().is_some_and(|e| e.key.expired())
        {
            self.bytes -= self.entries.pop_front().unwrap().bytes;
        }
        self.entries.push_back(Entry {
            key: Key::new(pic),
            bands,
            bytes,
        });
        self.bytes += bytes;
    }
}
