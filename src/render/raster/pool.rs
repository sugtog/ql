//! 最後に画面から外れたバッファだけ回収する。ウィンドウや先読みが
//! ImageSurfaceDataOwned を保持している間、その画素を次の図に転用しない。
use anyhow::Result;
use cairo::{Format, ImageSurface};
use std::sync::Mutex;

static SPARE: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());

struct Buffer(Vec<u8>);

impl AsMut<[u8]> for Buffer {
    fn as_mut(&mut self) -> &mut [u8] {
        &mut self.0
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        let mut spare = SPARE.lock().unwrap();
        if spare.len() == 2 {
            spare.remove(0);
        }
        spare.push(std::mem::take(&mut self.0));
    }
}

/// 画面専用。前の図が残っているので、必ず全画素を書き込んでから表示する。
pub(crate) fn screen_image(width: u32, height: u32) -> Result<ImageSurface> {
    let (w, h) = (width.try_into()?, height.try_into()?);
    let stride = Format::Rgb24.stride_for_width(width)?;
    let len = i64::from(stride) * i64::from(h);
    if len > 32 * 1024 * 1024 {
        return Ok(ImageSurface::create(Format::Rgb24, w, h)?);
    }
    let bytes = {
        let mut spare = SPARE.lock().unwrap();
        spare
            .iter()
            .position(|b| b.len() == len as usize)
            .map(|i| spare.swap_remove(i))
    }
    .unwrap_or_else(|| vec![0; len as usize]);
    Ok(ImageSurface::create_for_data(
        Buffer(bytes),
        Format::Rgb24,
        w,
        h,
        stride,
    )?)
}
