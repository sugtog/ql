//! Plate Carrée の画素階級を、行差分と水平ランで保持する SSH wire。
//!
//! 送信側では元の格子値を保持したまま一行ずつ階級化し、受信側では
//! `Scale` と現在の `Theme` から色を再構成する。したがってテーマ変更で
//! wire を作り直す必要がなく、フレームにも全画素の展開結果を残さない。

use super::{Raster, Samples, Scale, pixel};
use crate::{theme::Theme, view::Frame};
use anyhow::{Result, ensure};
use cairo::ImageSurface;
use serde::{Deserialize, Serialize};

const CANVAS: u8 = 254;
const MISSING: u8 = 255;
const LITERAL: u32 = 0;
const SAME: u32 = 1;
const REPEAT: u32 = 2;
const MAX_PIXELS: usize = 64 * 1024 * 1024;

/// 描画中にだけ展開する Plate Carrée の階級列。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Wire {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) left: i32,
    pub(crate) top: i32,
    pub(crate) data: Vec<u8>,
    pub(crate) all_missing: bool,
    /// 元の面で下限未満・上限超過だったセル数。画面側の凡例にだけ使う。
    #[serde(default)]
    pub(crate) outside: [u32; 2],
}

impl Wire {
    /// 受信側の画像面へ階級を直接書く。クラス列は前行だけを作業領域にする。
    pub(super) fn paint(
        &self,
        img: &mut ImageSurface,
        raster: &Raster,
        scale: &Scale,
        theme: &Theme,
    ) -> Result<()> {
        let (width, height, left, top) = (raster.width, raster.height, raster.left, raster.top);
        let wire_width = usize::try_from(self.width)?;
        let wire_height = usize::try_from(self.height)?;
        ensure!(
            wire_width == width && wire_height == height && self.left == left && self.top == top,
            "表示 wire の寸法が一致しません"
        );
        ensure!(
            wire_width
                .checked_mul(wire_height)
                .is_some_and(|n| n <= MAX_PIXELS),
            "表示 wire が大きすぎます"
        );
        ensure!(
            left >= 0
                && top >= 0
                && (left as usize)
                    .checked_add(width)
                    .is_some_and(|x| x <= img.width() as usize)
                && (top as usize)
                    .checked_add(height)
                    .is_some_and(|y| y <= img.height() as usize),
            "表示 wire が画像外です"
        );

        let mut colors = [[0_u8; 4]; 256];
        colors[CANVAS as usize] = pixel(theme.canvas);
        colors[MISSING as usize] = pixel(theme.missing);
        ensure!(
            scale.colors.len() + 2 <= CANVAS as usize,
            "色の階級が多すぎます"
        );
        colors[0] = pixel(scale.under);
        for (i, &color) in scale.colors.iter().enumerate() {
            colors[i + 1] = pixel(color);
        }
        colors[scale.colors.len() + 1] = pixel(scale.over);

        let stride = img.stride() as usize;
        let mut bytes = img.data()?;
        for row in bytes.chunks_exact_mut(stride) {
            row.as_chunks_mut::<4>().0.fill(colors[CANVAS as usize]);
        }

        let mut pos = 0;
        let mut previous = vec![CANVAS; width];
        let mut current = vec![CANVAS; width];
        for row in 0..height {
            decode_row(
                &self.data,
                &mut pos,
                &previous,
                &mut current,
                row == 0,
                &colors,
            )?;
            let dst = (top as usize + row) * stride + left as usize * 4;
            let output = &mut bytes[dst..dst + width * 4];
            for (out, &class) in output.as_chunks_mut::<4>().0.iter_mut().zip(&current) {
                *out = colors[class as usize];
            }
            std::mem::swap(&mut previous, &mut current);
        }
        ensure!(pos == self.data.len(), "表示 wire に余分なデータがあります");
        Ok(())
    }
}

/// `Raster` の Plate Carrée 対応を行ごとに階級化して wire にする。
pub(super) fn encode(raster: &Raster, frame: &Frame, scale: &Scale) -> Result<Option<Wire>> {
    let Samples::Regular(grid) = &*raster.samples else {
        return Ok(None);
    };
    if scale.cyclic || scale.colors.is_empty() || raster.width == 0 || raster.height == 0 {
        return Ok(None);
    }
    ensure!(
        scale.colors.len() + 2 <= CANVAS as usize,
        "色の階級が多すぎます"
    );
    let n = raster
        .width
        .checked_mul(raster.height)
        .ok_or_else(|| anyhow::anyhow!("表示 wire の画素数が不正です"))?;
    if n > MAX_PIXELS {
        return Ok(None);
    }

    let nx = frame.nx();
    let ny = frame.ny();
    ensure!(
        grid.cols.len() == raster.width && grid.rows.len() == raster.height,
        "表示 wire の格子数が一致しません"
    );
    let field = &frame.layer(frame.view.var).values;
    ensure!(
        field.len() == nx.saturating_mul(ny),
        "表示 wire の面が不正です"
    );
    use rayon::prelude::*;
    let classes = grid.classes(frame, scale, CANVAS, MISSING);
    let encode_rows = |rows: std::ops::Range<usize>| {
        let mut data = Vec::new();
        let w = raster.width;
        let begin = rows.start.saturating_sub(1);
        let mut strip = vec![CANVAS; w * (rows.end - begin)];
        classes(begin..rows.end, &mut strip);
        for j in rows {
            let i = (j - begin) * w;
            encode_row(
                &strip[i..i + w],
                &strip[i.saturating_sub(w)..i],
                j == 0,
                &mut data,
            );
        }
        data
    };
    // 各帯が先頭の直前1行も求めるので、逐次処理と同じ行差分を使える。
    const STRIP: usize = 96;
    let data = if n < 128 * 1024 {
        encode_rows(0..raster.height)
    } else {
        (0..raster.height.div_ceil(STRIP))
            .into_par_iter()
            .map(|b| encode_rows(b * STRIP..((b + 1) * STRIP).min(raster.height)))
            .collect::<Vec<_>>()
            .concat()
    };
    Ok(Some(Wire {
        width: raster.width.try_into()?,
        height: raster.height.try_into()?,
        left: raster.left,
        top: raster.top,
        data,
        all_missing: field.iter().all(|x| !x.is_finite()),
        outside: crate::render::outside_counts(frame, scale, frame.view.var)
            .map(|n| n.min(u32::MAX as usize) as u32),
    }))
}

fn encode_row(row: &[u8], previous: &[u8], first: bool, out: &mut Vec<u8>) {
    let mut i = 0;
    while i < row.len() {
        if !first && row[i] == previous[i] {
            let start = i;
            i += 1;
            while i < row.len() && row[i] == previous[i] {
                i += 1;
            }
            token(i - start, SAME, out);
            continue;
        }
        let start = i;
        let value = row[i];
        i += 1;
        while i < row.len() && row[i] == value && (first || row[i] != previous[i]) {
            i += 1;
        }
        if i - start >= 2 {
            token(i - start, REPEAT, out);
            out.push(value);
            continue;
        }
        i = start;
        while i < row.len() {
            if !first && i > start && row[i] == previous[i] {
                break;
            }
            if i > start && i + 1 < row.len() && row[i] == row[i + 1] {
                break;
            }
            i += 1;
        }
        token(i - start, LITERAL, out);
        out.extend_from_slice(&row[start..i]);
    }
}

fn token(length: usize, kind: u32, out: &mut Vec<u8>) {
    let mut value = (length as u32) << 2 | kind;
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn decode_row(
    data: &[u8],
    pos: &mut usize,
    previous: &[u8],
    current: &mut [u8],
    first: bool,
    colors: &[[u8; 4]; 256],
) -> Result<()> {
    let mut i = 0;
    while i < current.len() {
        let value = varint(data, pos)?;
        let kind = value & 3;
        let length = usize::try_from(value >> 2)?;
        ensure!(
            length > 0 && length <= current.len() - i,
            "表示 wire の行長が不正です"
        );
        ensure!(!first || kind != SAME, "表示 wire の先頭行が不正です");
        match kind {
            LITERAL => {
                ensure!(
                    *pos + length <= data.len(),
                    "表示 wire の値が不足しています"
                );
                current[i..i + length].copy_from_slice(&data[*pos..*pos + length]);
                *pos += length;
            }
            SAME => current[i..i + length].copy_from_slice(&previous[i..i + length]),
            REPEAT => {
                ensure!(*pos < data.len(), "表示 wire の値が不足しています");
                let class = data[*pos];
                *pos += 1;
                current[i..i + length].fill(class);
            }
            _ => anyhow::bail!("表示 wire の種類が不正です"),
        }
        for &class in &current[i..i + length] {
            ensure!(
                class == CANVAS || class == MISSING || colors[class as usize] != [0; 4],
                "表示 wire の階級が不正です"
            );
        }
        i += length;
    }
    Ok(())
}

fn varint(data: &[u8], pos: &mut usize) -> Result<u32> {
    let mut value = 0_u32;
    for shift in (0..35).step_by(7) {
        ensure!(*pos < data.len(), "表示 wire の長さが不足しています");
        let byte = data[*pos];
        *pos += 1;
        ensure!(shift < 28 || byte & 0x70 == 0, "表示 wire の長さが不正です");
        ensure!(
            shift != 28 || byte & 0xf0 == 0,
            "表示 wire の長さが不正です"
        );
        value |= u32::from(byte & 0x7f) << shift.min(28);
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    anyhow::bail!("表示 wire の長さが不正です")
}
