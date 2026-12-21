//! Minimal Blosc v1 reader for the Zarr v2 chunks used by ARCO-ERA5.
//!
//! A Zarr chunk is a single Blosc stream.  Blosc stores independent compressed
//! blocks and an offset table in the first bytes, so one pressure level can be
//! fetched by Range GET and decoded without downloading the other levels.

use anyhow::{Context, Result, ensure};
use std::ops::Range;

pub(super) const HEADER_BYTES: u64 = 4096;
pub(super) const MAX_RANGE: usize = 32 * 1024 * 1024;
const PREFIX_BYTES: usize = 16;
const MAX_BLOCKS: usize = 1_000_000;

#[derive(Debug)]
pub(super) struct Layout {
    pub(super) nbytes: usize,
    pub(super) blocksize: usize,
    pub(super) cbytes: usize,
    offsets: Vec<u32>,
    prefix: [u8; 4],
}

impl Layout {
    pub(super) fn from_header(header: &[u8], expected: usize) -> Result<Self> {
        ensure!(
            header.len() >= PREFIX_BYTES,
            "Blosc chunk のヘッダーが短すぎます"
        );
        // ARCO の v1 Blosc は byte shuffle + LZ4。0x10 の時はブロックを分割しない。
        ensure!(
            header[..2] == [2, 1] && matches!(header[2], 0x21 | 0x31) && matches!(header[3], 4 | 8),
            "未対応の Blosc 圧縮方式です"
        );
        let nbytes = read_u32(header, 4)? as usize;
        let blocksize = read_u32(header, 8)? as usize;
        let cbytes = read_u32(header, 12)? as usize;
        ensure!(
            nbytes == expected,
            "ERA5 の chunk サイズが想定と異なります。{nbytes} != {expected}"
        );
        ensure!(
            blocksize > 0 && cbytes >= PREFIX_BYTES && blocksize.is_multiple_of(header[3] as usize),
            "Blosc chunk の block サイズが不正です"
        );
        let blocks = nbytes.div_ceil(blocksize);
        ensure!(
            blocks > 0 && blocks <= MAX_BLOCKS,
            "Blosc chunk の block 数が不正です"
        );
        let table = PREFIX_BYTES
            .checked_add(4 * blocks)
            .context("Blosc chunk の offset table が大きすぎます")?;
        ensure!(
            header.len() >= table,
            "Blosc chunk の offset table が不足しています"
        );
        let mut offsets = Vec::with_capacity(blocks);
        for bytes in header[PREFIX_BYTES..table].as_chunks::<4>().0 {
            offsets.push(u32::from_le_bytes(*bytes));
        }
        ensure!(
            offsets.windows(2).all(|p| p[0] < p[1])
                && offsets[0] as usize >= table
                && (offsets.last().copied().unwrap() as usize) < cbytes,
            "Blosc chunk の offset table が不正です"
        );
        Ok(Self {
            nbytes,
            blocksize,
            cbytes,
            offsets,
            prefix: header[..4].try_into().unwrap(),
        })
    }

    fn blocks_for(&self, bytes: Range<usize>) -> Result<(usize, usize, usize, usize)> {
        let Range { start, end } = bytes;
        ensure!(
            start < end && end <= self.nbytes,
            "ERA5 の読み取り範囲が不正です"
        );
        let first = start / self.blocksize;
        let last = end.div_ceil(self.blocksize);
        ensure!(
            first < self.offsets.len() && last <= self.offsets.len(),
            "ERA5 の層に対応する Blosc ブロックがありません"
        );
        let raw_start = first
            .checked_mul(self.blocksize)
            .context("Blosc ブロックの始端が大きすぎます")?;
        // The last selected block is independent but may extend beyond the
        // requested level.  Decode that complete block and slice the plane
        // below; only the final chunk block can be shorter than `blocksize`.
        let raw_end = last
            .checked_mul(self.blocksize)
            .context("Blosc ブロックの終端が大きすぎます")?
            .min(self.nbytes)
            .max(raw_start);
        Ok((first, last, raw_start, raw_end))
    }

    pub(super) fn packed_range(&self, bytes: Range<usize>) -> Result<(usize, usize)> {
        let (first, last, _, _) = self.blocks_for(bytes)?;
        let start = *self
            .offsets
            .get(first)
            .context("Blosc の始端ブロックがありません")? as usize;
        let end = self
            .offsets
            .get(last)
            .copied()
            .unwrap_or(self.cbytes as u32) as usize;
        ensure!(
            start < end && end <= self.cbytes,
            "Blosc chunk の圧縮範囲が不正です"
        );
        Ok((start, end))
    }
}

fn read_u32(bytes: &[u8], start: usize) -> Result<u32> {
    let end = start
        .checked_add(4)
        .context("Blosc chunk の読み取り位置が大きすぎます")?;
    let value = bytes
        .get(start..end)
        .context("Blosc chunk のヘッダーが短すぎます")?;
    Ok(u32::from_le_bytes(value.try_into().unwrap()))
}

impl Layout {
    fn packed_block<'a>(&self, packed: &'a [u8], block: usize, offset: usize) -> Result<&'a [u8]> {
        let start = *self
            .offsets
            .get(block)
            .context("Blosc のブロックが不足しています")? as usize;
        let end = self
            .offsets
            .get(
                block
                    .checked_add(1)
                    .context("Blosc のブロック番号が大きすぎます")?,
            )
            .copied()
            .unwrap_or(self.cbytes as u32) as usize;
        ensure!(
            offset <= start && start < end,
            "Blosc のブロック境界が不正です"
        );
        packed
            .get(start - offset..end - offset)
            .context("Blosc のブロックが不足しています")
    }

    /// ブロック内の LZ4 ストリームを展開し、shuffle 後のバイトを戻す。
    fn decode_shuffled(&self, packed: &[u8], shuffled: &mut [u8]) -> Result<()> {
        let width = self.prefix[3] as usize;
        let splits = if self.prefix[2] & 0x10 != 0 || shuffled.len() < self.blocksize {
            1
        } else {
            width
        };
        ensure!(
            !shuffled.is_empty()
                && shuffled.len().is_multiple_of(width)
                && shuffled.len().is_multiple_of(splits),
            "Blosc ブロック長が不正です"
        );
        let mut start = 0;
        let part_len = shuffled.len() / splits;
        for dst in shuffled.chunks_exact_mut(part_len) {
            let n = read_u32(packed, start)? as usize;
            start = start
                .checked_add(4)
                .context("LZ4 データの位置が大きすぎます")?;
            let end = start
                .checked_add(n)
                .context("LZ4 データの終端が大きすぎます")?;
            let part = packed.get(start..end).context("LZ4 データが短すぎます")?;
            if n == dst.len() {
                dst.copy_from_slice(part);
            } else {
                ensure!(
                    lz4_flex::block::decompress_into(part, dst)? == dst.len(),
                    "LZ4 の展開長が一致しません"
                );
            }
            start = end;
        }
        ensure!(start == packed.len(), "Blosc のブロック境界が一致しません");
        Ok(())
    }

    /// ブロック内の LZ4 ストリームを順に展開し、同じ桁ごとに並んだバイトを戻す。
    fn decode(&self, packed: &[u8], output: &mut [u8], scratch: &mut [u8]) -> Result<()> {
        let width = self.prefix[3] as usize;
        ensure!(
            scratch.len() >= output.len(),
            "Blosc の作業領域が不足しています"
        );
        let shuffled = &mut scratch[..output.len()];
        self.decode_shuffled(packed, shuffled)?;
        fn unshuffle<const W: usize>(src: &[u8], dst: &mut [u8]) {
            let count = dst.len() / W;
            for (i, item) in dst.as_chunks_mut::<W>().0.iter_mut().enumerate() {
                *item = std::array::from_fn(|j| src[j * count + i]);
            }
        }
        if width == 4 {
            unshuffle::<4>(shuffled, output)
        } else {
            unshuffle::<8>(shuffled, output)
        }
        Ok(())
    }

    fn unpack(&self, packed: &[u8], first: usize, offset: usize, raw: &mut [u8]) -> Result<()> {
        ensure!(!raw.is_empty(), "Blosc の展開先が空です");
        let mut scratch = vec![0_u8; self.blocksize.min(raw.len())];
        for (i, part) in raw.chunks_mut(self.blocksize).enumerate() {
            let block = first
                .checked_add(i)
                .context("Blosc のブロック番号が大きすぎます")?;
            let data = self.packed_block(packed, block, offset)?;
            self.decode(data, part, &mut scratch[..part.len()])?;
        }
        Ok(())
    }
}

pub(super) fn decompress_full(data: &[u8], count: usize, width: usize) -> Result<Vec<u8>> {
    ensure!(count <= 1_000_000, "座標が長すぎます");
    let expected = count
        .checked_mul(width)
        .context("座標のバイト数が大きすぎます")?;
    let layout = Layout::from_header(data, expected)?;
    ensure!(
        layout.cbytes == data.len() && layout.prefix[3] as usize == width,
        "ARCO-ERA5 の座標形式が異なります"
    );
    let mut output = vec![0u8; layout.nbytes];
    layout.unpack(data, 0, 0, &mut output)?;
    Ok(output)
}

fn unshuffle_f32(src: &[u8], start: usize, output: &mut [f32]) -> Result<()> {
    ensure!(src.len().is_multiple_of(4), "Blosc ブロック長が不正です");
    let count = src.len() / 4;
    let end = start
        .checked_add(output.len())
        .context("Blosc の展開位置が大きすぎます")?;
    ensure!(end <= count, "Blosc の展開長が一致しません");
    let (lane0, rest) = src.split_at(count);
    let (lane1, rest) = rest.split_at(count);
    let (lane2, lane3) = rest.split_at(count);
    for (i, value) in output.iter_mut().enumerate() {
        let index = start + i;
        let bits = u32::from(lane0[index])
            | (u32::from(lane1[index]) << 8)
            | (u32::from(lane2[index]) << 16)
            | (u32::from(lane3[index]) << 24);
        *value = f32::from_bits(bits);
    }
    Ok(())
}

/// 必要な緯度行だけを復元する。両端の圧縮ブロックは全部展開する。
pub(super) fn decode_level(
    packed: &[u8],
    layout: &Layout,
    bytes: Range<usize>,
) -> Result<Vec<f32>> {
    ensure!(layout.prefix[3] == 4, "ERA5 の浮動小数点数の型が異なります");
    let (first, last, raw_start, raw_end) = layout.blocks_for(bytes.clone())?;
    let (compressed_start, compressed_end) = layout.packed_range(bytes.clone())?;
    ensure!(
        packed.len() == compressed_end - compressed_start,
        "ERA5 の圧縮ブロック長が想定と異なります。{} != {}",
        packed.len(),
        compressed_end - compressed_start
    );
    let Range {
        start: plane_start,
        end: plane_end,
    } = bytes;
    ensure!(
        plane_start.is_multiple_of(4) && plane_end.is_multiple_of(4),
        "ERA5 の緯度行境界が不正です"
    );
    let mut scratch = vec![0_u8; layout.blocksize.min(raw_end - raw_start)];
    let mut output = vec![0_f32; (plane_end - plane_start) / 4];
    for block in first..last {
        let block_start = block
            .checked_mul(layout.blocksize)
            .context("Blosc ブロックの始端が大きすぎます")?;
        let block_end = block_start
            .checked_add(layout.blocksize)
            .context("Blosc ブロックの終端が大きすぎます")?
            .min(layout.nbytes);
        let block_len = block_end - block_start;
        let data = layout.packed_block(packed, block, compressed_start)?;
        let shuffled = &mut scratch[..block_len];
        layout.decode_shuffled(data, shuffled)?;
        let copy_start = plane_start.max(block_start);
        let copy_end = plane_end.min(block_end);
        if copy_start < copy_end {
            ensure!(
                (copy_start - block_start).is_multiple_of(4)
                    && (copy_end - copy_start).is_multiple_of(4),
                "Blosc pressure-level の境界が不正です"
            );
            let src_start = (copy_start - block_start) / 4;
            let dst_start = (copy_start - plane_start) / 4;
            let count = (copy_end - copy_start) / 4;
            unshuffle_f32(
                shuffled,
                src_start,
                &mut output[dst_start..dst_start + count],
            )?;
        }
    }
    Ok(output)
}

pub(super) fn read_level(
    object: &str,
    layout: &Layout,
    level: usize,
    rows: Range<usize>,
    transfer: &super::http::Transfer<'_>,
) -> Result<Vec<f32>> {
    let bytes = super::level_bytes(level, rows);
    let (start, end) = layout.packed_range(bytes.clone())?;
    // 全球を取得済みなら再通信せず、検査済みの一部分だけ展開する。
    let full = layout.packed_range(super::level_bytes(level, super::ROWS))?;
    if (start, end) != full
        && let Some(data) = transfer.on_disk(object, full.0, full.1)
    {
        return decode_level(&data[start - full.0..end - full.0], layout, bytes);
    }
    let data = transfer.get_range(object, start as u64, end as u64 - 1, MAX_RANGE)?;
    decode_level(&data, layout, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(width: usize, values: &[u64]) -> Vec<u8> {
        let nbytes = values.len() * width;
        let table = PREFIX_BYTES + 4;
        let mut data = vec![0_u8; table + 4 + nbytes];
        data[..4].copy_from_slice(&[2, 1, 0x31, width as u8]);
        data[4..8].copy_from_slice(&(nbytes as u32).to_le_bytes());
        data[8..12].copy_from_slice(&(nbytes as u32).to_le_bytes());
        let cbytes = data.len() as u32;
        data[12..16].copy_from_slice(&cbytes.to_le_bytes());
        data[16..20].copy_from_slice(&(table as u32).to_le_bytes());
        data[20..24].copy_from_slice(&(nbytes as u32).to_le_bytes());
        for lane in 0..width {
            for (i, &value) in values.iter().enumerate() {
                data[24 + lane * values.len() + i] = (value >> (8 * lane)) as u8;
            }
        }
        data
    }

    #[test]
    fn decodes_uncompressed_shuffle_and_rejects_bad_ranges() -> Result<()> {
        let data = chunk(4, &[0x3f80_0000, 0x7fc0_0001]);
        assert_eq!(
            decompress_full(&data, 2, 4)?,
            [0x00, 0x00, 0x80, 0x3f, 0x01, 0x00, 0xc0, 0x7f]
        );
        let layout = Layout::from_header(&data, 8)?;
        let mut scratch = [0_u8; 8];
        assert!(layout.decode_shuffled(&[0, 0, 0, 0], &mut scratch).is_err());
        assert!(decompress_full(&data[..data.len() - 1], 2, 4).is_err());
        assert!(decompress_full(&data, 1_000_000, usize::MAX).is_err());
        Ok(())
    }

    #[test]
    fn partial_level_keeps_original_bits_and_rejects_bad_slices() -> Result<()> {
        let data = chunk(4, &[0, 0x8000_0000, 0x7fc0_0001, 0x3f80_0000]);
        let layout = Layout::from_header(&data, 16)?;
        let packed = &data[20..];
        let part = decode_level(packed, &layout, 4..12)?;
        assert_eq!(
            part.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
            [0x8000_0000, 0x7fc0_0001]
        );
        for r in [7..12, 8..8, 12..20] {
            assert!(decode_level(packed, &layout, r).is_err());
        }
        assert!(decode_level(&packed[..packed.len() - 1], &layout, 4..12).is_err());
        Ok(())
    }

    #[test]
    fn decodes_eight_byte_values() -> Result<()> {
        let data = chunk(8, &[0x0123_4567_89ab_cdef]);
        assert_eq!(
            decompress_full(&data, 1, 8)?,
            0x0123_4567_89ab_cdef_u64.to_le_bytes()
        );
        Ok(())
    }

    #[test]
    fn regional_rows_keep_one_range_and_reduce_era5_bytes() -> Result<()> {
        // 512 KiB ごとに格納された圧縮ブロックの境界を再現する。
        let nbytes = super::super::PLANE_BYTES * 37;
        let blocksize = 512 * 1024;
        let count = nbytes.div_ceil(blocksize);
        let offset = |i: usize| 4096 + i * 260_000;
        let mut header = vec![2, 1, 0x21, 4];
        for word in [nbytes, blocksize, offset(count)]
            .into_iter()
            .chain((0..count).map(offset))
        {
            header.extend((word as u32).to_le_bytes());
        }
        let layout = Layout::from_header(&header, nbytes)?;
        let full = layout.packed_range(super::super::level_bytes(0, super::super::ROWS))?;
        let regional = layout.packed_range(super::super::level_bytes(0, 438..563))?;
        assert_eq!(regional, (offset(4), offset(7)));
        assert!(regional.1 - regional.0 < full.1 - full.0);
        assert_eq!(full.1 - full.0, 8 * 260_000);
        Ok(())
    }
}
