//! PNG は常に可逆 RGB。色塗りは走査線を帯に分け、保存時だけ並列圧縮する。
use super::rgb_bytes;
use crate::view::{Frame, Mode};
use anyhow::{Result, ensure};
use cairo::ImageSurface;
use png::{Filter, chunk::IDAT};
use rayon::prelude::*;
use std::io::{BufWriter, Write};
use zlib_rs::{
    Deflate, DeflateFlush, Status,
    adler32::{adler32, adler32_combine},
    compress_bound,
};

// 遅い帯が残っても各ワーカーに次の仕事があるよう、複数の帯をまとめて渡す。
const BATCH: usize = 48;

fn parallel(frame: &Frame, native: &[u8], height: usize) -> bool {
    let v = &frame.view;
    if v.series || !matches!(v.mode, Mode::Fill | Mode::Mesh) || rayon::current_num_threads() < 3 {
        return false;
    }
    if !v.map() {
        // 縦の格子に対して十分な走査線がある断面で圧縮の効果が大きい。
        return v.overlay.is_none() && frame.nx() >= frame.ny() && frame.ny() <= height / 12;
    }
    // 余白が多い地図は圧縮に時間がかかる。白以外が約1/4以上かを標本で判定。
    let pixels = native.as_chunks::<4>().0;
    let stride = 257;
    let painted = pixels
        .iter()
        .step_by(stride)
        .filter(|&&p| u32::from_ne_bytes(p) & 0x00ff_ffff != 0x00ff_ffff)
        .count();
    painted * 4 >= pixels.len().div_ceil(stride)
}

pub fn png(img: &ImageSurface, dpi: u32, out: impl Write) -> Result<()> {
    write(img, dpi, out, None)
}

pub(super) fn save(img: &ImageSurface, frame: &Frame, dpi: u32, out: impl Write) -> Result<()> {
    write(img, dpi, out, Some(frame))
}

fn write(img: &ImageSurface, dpi: u32, out: impl Write, frame: Option<&Frame>) -> Result<()> {
    let (width, height) = (img.width() as u32, img.height() as u32);
    let mut enc = png::Encoder::new(BufWriter::new(out), width, height);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Balanced);
    enc.set_filter(Filter::NoFilter);
    let ppm = (dpi as f64 / 0.0254).round() as u32;
    enc.set_pixel_dims(Some(png::PixelDimensions {
        xppu: ppm,
        yppu: ppm,
        unit: png::Unit::Meter,
    }));
    let mut w = enc.write_header()?;
    let mut encoded = None;
    if let Some(frame) = frame {
        img.with_data(|pixels| {
            if parallel(frame, pixels, height as usize) {
                encoded = Some(stripes(&mut w, pixels, width as usize, BATCH));
            }
        })?;
    }
    match encoded {
        Some(result) => result?,
        None => w.write_image_data(&rgb_bytes(img)?)?,
    }
    w.finish()?;
    Ok(())
}

fn stripes(
    w: &mut png::Writer<impl Write>,
    native: &[u8],
    width: usize,
    batch_size: usize,
) -> Result<()> {
    // Cairo の RGB24 は上位の1バイトを使わない32ビット整数。帯ごとに RGB に詰め直す。
    let pitch = 4 * width;
    let stride = 3 * width;
    let rows = (native.len() / pitch)
        .div_ceil(12)
        .min((1 << 20) / stride)
        .max(1);
    let size = rows * pitch;
    let compress = |block: &[u8], last: bool| -> Result<_> {
        let mut scan = vec![0; block.len() / pitch * (stride + 1)];
        for (row, src) in scan
            .chunks_exact_mut(stride + 1)
            .zip(block.chunks_exact(pitch))
        {
            super::copy_rgb(src, &mut row[1..]);
        }
        // 帯の境界はバイト境界でそろえ、最後だけ終端にする。
        let flush = if last {
            DeflateFlush::Finish
        } else {
            DeflateFlush::SyncFlush
        };
        let mut deflater = Deflate::new(9, false, 15);
        let mut out = vec![0; compress_bound(scan.len()) + 16];
        let status = deflater
            .compress(&scan, &mut out, flush)
            .map_err(|_| anyhow::anyhow!("PNG の圧縮に失敗しました"))?;
        ensure!(
            deflater.total_in() as usize == scan.len()
                && deflater.total_out() < out.len() as u64
                && (!last || status == Status::StreamEnd),
            "PNG の圧縮に失敗しました"
        );
        out.truncate(deflater.total_out() as usize);
        Ok((out.into_boxed_slice(), adler32(1, &scan), scan.len() as u64))
    };

    // 32 KiB 窓の zlib ストリーム。大判でも圧縮結果を保持するのは最大48帯まで。
    w.write_chunk(IDAT, &[0x78, 0xda])?;
    let mut checksum = 1;
    let mut batches = native.chunks(batch_size * size).peekable();
    while let Some(batch) = batches.next() {
        let last = batches.peek().is_none();
        let blocks: Vec<_> = batch
            .par_chunks(size)
            .enumerate()
            .map(|(i, block)| compress(block, last && (i + 1) * size >= batch.len()))
            .collect::<Result<_>>()?;
        for (data, sum, len) in blocks {
            w.write_chunk(IDAT, &data)?;
            checksum = adler32_combine(checksum, sum, len);
        }
    }
    w.write_chunk(IDAT, &checksum.to_be_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn split_rows_decode_exactly_including_stripe_boundaries() -> Result<()> {
        for (width, height) in [(7, 1), (283, 161), (3101, 1813)] {
            let mut seed = 42_u32;
            let data: Vec<_> = (0..width * height * 3)
                .map(|i| {
                    if height > 1000 {
                        return (i / 8192) as u8;
                    }
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    (seed >> 24) as u8
                })
                .collect();
            let mut bytes = vec![];
            let mut enc = png::Encoder::new(&mut bytes, width, height);
            enc.set_color(png::ColorType::Rgb);
            let mut writer = enc.write_header()?;
            let native: Vec<_> = data
                .as_chunks::<3>()
                .0
                .iter()
                .flat_map(|&[r, g, b]| u32::from_be_bytes([0xaa, r, g, b]).to_ne_bytes())
                .collect();
            // 実際の大判出力と同様に複数バッチに分け、最後の帯を端数にする。
            stripes(&mut writer, &native, width as usize, 5)?;
            writer.finish()?;
            let mut decoder = png::Decoder::new(Cursor::new(bytes)).read_info()?;
            let mut output = vec![0; data.len()];
            decoder.next_frame(&mut output)?;
            assert!(output == data);
        }
        Ok(())
    }
}
