//! SSH で地図を送る。色境界に接するセルは四隅の値をそのまま保つ。
//! 内側では同じ階級の値なら補間結果も同じ階級になるため、色番号だけで足りる。
//! 数値照会はカーソルを中心とした小領域、書き出しは常に元の面を使う。
use crate::{
    color::{Scale, lower_cut, upper_cut},
    model::Meta,
    render::{self, Size},
    view::{Frame, Mode, Operation, Pick, View},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Display {
    pub size: Size,
    pub wind: Vec<u32>,
    #[serde(default)]
    pub raster: Option<render::Wire>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Packet {
    frame: Frame,
    index: Vec<u8>,
    values: Vec<f32>,
    bands: Vec<f32>,
}

const EXACT: u8 = 254;
const MISSING: u8 = 255;

pub fn eligible(v: &View, m: &Meta) -> bool {
    v.map()
        && !v.series
        && !v.analysis.derived()
        && v.resample.is_none()
        && v.op == Operation::Raw
        && v.overlay.is_none()
        && !v.picks.iter().any(|p| matches!(p, Some(Pick::Mean(..))))
        && m.nx().saturating_mul(m.ny()) >= 16_384
        && (v.mode == Mode::Wind && v.wind.is_some()
            || matches!(v.mode, Mode::Mesh | Mode::Fill)
                && v.wind.is_none_or(|uv| !uv.contains(&v.var)))
}

fn valid_size(size: Size) -> bool {
    size.scale > 0.
        && size.scale.is_finite()
        && size.width <= 16384
        && size.height <= 16384
        && size.bottom < size.height
        && size.width as f64 / size.scale <= 16384.
        && size.height as f64 / size.scale <= 16384.
}
impl Display {
    pub(crate) fn for_map(frame: &Frame, size: Size) -> Result<Self> {
        ensure!(valid_size(size), "表示サイズが不正です");
        let mut wind = Vec::new();
        if frame.view.wind.is_some() {
            let g = size.geometry(frame)?;
            let map = g.map.context("ベクトルの投影範囲が不正です")?;
            ensure!(
                render::wind::Vectors::SPACING.contains(&frame.view.vectors.spacing),
                "ベクトルの間隔が不正です"
            );
            wind = render::wind::sample_indices(&map, frame, size.scale);
        }
        Ok(Self {
            size,
            wind,
            raster: None,
        })
    }
}
/// 間引く点は全格子から求め、読み込んだ風の配列だけ先頭行をずらす。
pub(crate) fn sample_wind(frame: &mut Frame, size: Size, first_row: usize) -> Result<()> {
    let display = Display::for_map(frame, size)?;
    let wind = &display.wind;
    if let Some(pair) = frame.view.wind {
        let offset = first_row * frame.nx();
        for l in &mut frame.layers {
            if pair.contains(&l.var) {
                ensure!(
                    wind.iter()
                        .all(|&i| (offset..offset + l.values.len()).contains(&(i as usize))),
                    "風の緯度行が不足しています"
                );
                l.values = std::sync::Arc::new(
                    wind.iter()
                        .map(|&i| l.values[i as usize - offset])
                        .collect(),
                );
            }
        }
    }
    frame.display = Some(display);
    Ok(())
}

impl Packet {
    pub(crate) fn has_raster(&self) -> bool {
        self.frame
            .display
            .as_ref()
            .is_some_and(|display| display.raster.is_some())
    }

    pub(crate) fn encode(f: &Frame, fields: &[Meta], size: Size) -> Result<Option<Self>> {
        let v = &f.view;
        if !eligible(v, &fields[v.var])
            || f.nx() < 3
            || f.ny() < 3
            || !valid_size(size)
            || f.display
                .as_ref()
                .is_some_and(|d| d.size != size || d.raster.is_some())
        {
            return Ok(None);
        }
        let mut frame = f.clone();
        if frame.display.is_none() {
            sample_wind(&mut frame, size, 0)?;
        }
        let mut packet = Self {
            frame,
            index: vec![],
            values: vec![],
            bands: vec![],
        };
        if v.mode != Mode::Wind {
            let sc = render::scale(f, fields, v.var)?;
            if sc.cyclic || sc.levels.is_empty() || sc.levels.len() + 1 > EXACT as usize {
                return Ok(None);
            }
            let raster = if v.projection == crate::projection::Projection::PlateCarree {
                render::wire(f, &sc, size)?
            } else {
                None
            };
            if let Some(raster) = raster {
                packet.frame.display.as_mut().unwrap().raster = Some(raster);
            } else {
                packet.pack(f, &sc);
            }
            packet.frame.layers[0].values = Default::default();
        }
        Ok(Some(packet))
    }

    fn pack(&mut self, f: &Frame, sc: &Scale) {
        let field = &f.layer(f.view.var).values;
        let mut edges: Vec<_> = sc.levels.iter().copied().map(lower_cut).collect();
        *edges.last_mut().unwrap() = upper_cut(*sc.levels.last().unwrap()).next_up();
        self.bands.resize(edges.len() + 1, f32::NAN);
        self.index.reserve(field.len());
        let (mut low, mut high, mut band) = (0., 0., 0);
        for &x in field.iter() {
            if !x.is_finite() {
                self.index.push(MISSING);
                continue;
            }
            let y = f64::from(x);
            if !(low <= y && y < high) {
                band = edges.partition_point(|&v| v <= y);
                low = if band == 0 {
                    f64::NEG_INFINITY
                } else {
                    edges[band - 1]
                };
                high = edges.get(band).copied().unwrap_or(f64::INFINITY);
                self.bands[band] = x;
            }
            self.index.push(band as u8);
        }
        if f.view.mode == Mode::Mesh {
            return;
        }
        let n = f.nx();
        let ids = &self.index;
        let mut mask = vec![false; ids.len()];
        // 日付変更線の両端を含め、外周は元の数値を送る。
        for i in n + 1..ids.len() - n - 1 {
            let k = ids[i];
            mask[i] = ids[i - 1] == k
                && ids[i + 1] == k
                && ids[i - n - 1..=i - n + 1] == [k; 3]
                && ids[i + n - 1..=i + n + 1] == [k; 3];
        }
        for (i, id) in self.index.iter_mut().enumerate() {
            if *id != MISSING && (!mask[i] || i % n == 0 || i % n == n - 1) {
                *id = EXACT;
                self.values.push(field[i]);
            }
        }
    }

    pub(crate) fn decode(self) -> Result<Frame> {
        let Self {
            mut frame,
            index,
            values,
            bands,
        } = self;
        let d = frame.display.as_ref().context("表示寸法がありません")?;
        let n = frame
            .nx()
            .checked_mul(frame.ny())
            .context("格子数が不正です")?;
        ensure!(
            d.wind.iter().all(|&i| (i as usize) < n),
            "風の格子番号が不正です"
        );
        if let Some(uv) = frame.view.wind {
            for id in uv {
                ensure!(
                    frame.layer(id).values.len() == d.wind.len(),
                    "風の点数が一致しません"
                );
            }
        }
        if frame.view.mode != Mode::Wind && d.raster.is_none() {
            ensure!(
                index.len() == n && n <= 64 * 1024 * 1024,
                "表示する格子数が一致しません"
            );
            let mut samples = values.into_iter();
            let mut plane = Vec::with_capacity(n);
            for i in index {
                plane.push(match i {
                    EXACT => samples.next().context("境界の値が不足しています")?,
                    MISSING => f32::NAN,
                    k => *bands.get(k as usize).context("色の階級が不正です")?,
                })
            }
            ensure!(samples.next().is_none(), "境界の値が余分です");
            frame.layers[0].values = plane.into();
        } else if d.raster.is_some() {
            ensure!(
                index.is_empty() && values.is_empty() && bands.is_empty(),
                "画素 wire に格子値が余分です"
            );
        }
        Ok(frame)
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Tile {
    pub view: View,
    origin: [usize; 2],
    width: usize,
    fields: Vec<Vec<f32>>,
}
impl Tile {
    fn area(
        [i, j]: [usize; 2],
        nx: usize,
        rows: std::ops::Range<usize>,
    ) -> Result<([usize; 2], usize, usize)> {
        ensure!(i < nx && rows.contains(&j), "照会できる範囲外です");
        let origin = [i.saturating_sub(16), j.saturating_sub(16).max(rows.start)];
        let width = 33.min(nx - origin[0]);
        let height = 33.min(rows.end - origin[1]);
        Ok((origin, width, height))
    }

    /// 表示点から外れた風も、照会位置の周囲だけ実際の入力から計算する。
    pub(crate) fn filtered(
        view: &View,
        point: [usize; 2],
        [nx, ny]: [usize; 2],
        read: impl FnOnce(&[u32]) -> Result<Vec<crate::view::Layer>>,
    ) -> Result<Self> {
        let (origin, width, height) = Self::area(point, nx, 0..ny)?;
        let mut indices = Vec::with_capacity(width * height);
        for row in origin[1]..origin[1] + height {
            let start = row * nx + origin[0];
            indices.extend((start..start + width).map(|i| i as u32));
        }
        let fields = read(&indices)?
            .into_iter()
            .map(|layer| std::sync::Arc::unwrap_or_clone(layer.values))
            .collect();
        Ok(Self {
            view: view.clone(),
            origin,
            width,
            fields,
        })
    }
    pub fn new(f: &Frame, point: [usize; 2]) -> Result<Self> {
        Self::from_rows(f, point, 0..f.ny())
    }
    pub(crate) fn from_rows(
        f: &Frame,
        [i, j]: [usize; 2],
        rows: std::ops::Range<usize>,
    ) -> Result<Self> {
        ensure!(
            f.display.is_none()
                && rows.end <= f.ny()
                && f.layers
                    .iter()
                    .all(|l| l.values.len() == f.nx() * f.ny()
                        || l.values.len() == f.nx() * rows.len()),
            "照会できる範囲外です"
        );
        let (origin, width, height) = Self::area([i, j], f.nx(), rows.clone())?;
        let fields = f
            .layers
            .iter()
            .map(|l| {
                let mut tile = Vec::with_capacity(width * height);
                let offset = if l.values.len() == f.nx() * f.ny() {
                    0
                } else {
                    rows.start
                };
                for row in origin[1]..origin[1] + height {
                    let a = (row - offset) * f.nx() + origin[0];
                    tile.extend_from_slice(&l.values[a..a + width]);
                }
                tile
            })
            .collect();
        Ok(Self {
            view: f.view.clone(),
            origin,
            width,
            fields,
        })
    }
    pub fn value(&self, ij: [usize; 2], layer: usize) -> Option<f32> {
        let col = ij[0].checked_sub(self.origin[0])?;
        let row = ij[1].checked_sub(self.origin[1])?;
        if col >= self.width {
            return None;
        }
        self.fields.get(layer)?.get(row * self.width + col).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        projection::Projection,
        render::Renderer,
        view::{Axis, Dimension, Layer},
    };
    use std::sync::Arc;

    #[test]
    fn display_is_pixel_identical_and_cursor_uses_original_values() -> Result<()> {
        let (nx, ny) = (192, 97);
        let fields = ["q", "u", "v"].map(|name| Meta {
            name: name.into(),
            lon: (0..nx).map(|x| x as f64 * 360. / nx as f64).collect(),
            lat: (0..ny)
                .map(|y| -90. + y as f64 * 180. / (ny - 1) as f64)
                .collect(),
            cyclic: true,
            units: if name == "q" { "g/kg" } else { "m/s" }.into(),
            ..Default::default()
        });
        let mut f = Frame {
            view: View {
                wind: Some([1, 2]),
                levels: Some([-6., 6., 2.]),
                ..Default::default()
            },
            dims: [Axis::Lon, Axis::Lat].map(|axis| Dimension {
                axis,
                values: axis.coords(&fields[0]),
                cyclic: axis == Axis::Lon,
                ..Default::default()
            }),
            layers: (0..3)
                .map(|var| Layer {
                    var,
                    min: -12.,
                    max: 12.,
                    sampled: true,
                    values: Arc::new(
                        (0..nx * ny)
                            .map(|i| {
                                if i % 211 == 0 {
                                    f32::NAN
                                } else {
                                    (((i % nx + var) as f32 * 0.04).sin()
                                        + ((i / nx) as f32 * 0.03).cos())
                                        * 6.
                                }
                            })
                            .collect(),
                    ),
                    ..Default::default()
                })
                .collect(),
            wind_max: 16.,
            wind_rms: 8.,
            ..Default::default()
        };
        let mut r = Renderer::new()?;
        let size = Size::screen(820, 540, 1.);
        for (mode, proj) in [
            (Mode::Fill, Projection::PlateCarree),
            (Mode::Mesh, Projection::PlateCarree),
            (Mode::Mesh, Projection::Robinson),
        ] {
            f.view.mode = mode;
            f.view.projection = proj;
            let p = Packet::encode(&f, &fields, size)?.unwrap();
            assert!(p.values.len() < nx * ny / 2);
            assert_eq!(
                p.frame.display.as_ref().unwrap().raster.is_some(),
                proj == Projection::PlateCarree
            );
            let wire = bincode::serialize(&p)?;
            let public = bincode::deserialize::<Packet>(&wire)?.decode()?;
            let mut a = r.raster(&f, &fields, size, false)?.0;
            let mut b = r.raster(&public, &fields, size, false)?.0;
            assert_eq!(
                a.data()?
                    .iter()
                    .zip(b.data()?.iter())
                    .filter(|(x, y)| x != y)
                    .count(),
                0
            );
            assert!(r.raster(&public, &fields, size, true).is_err());
            let ij = [67, 55];
            let tile = Tile::new(&f, ij)?;
            for (k, layer) in f.layers.iter().take(3).enumerate() {
                assert_eq!(tile.value(ij, k), Some(layer.values[55 * nx + 67]));
                assert_eq!(tile.value([0, 0], k), None);
            }
            assert!(Tile::new(&public, ij).is_err());
        }
        Ok(())
    }
}
