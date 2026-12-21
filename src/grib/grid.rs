//! GRIB の i・j、交互走査を南→北の行、西→東の列へ変換する。
//! https://codes.ecmwf.int/grib/format/grib2/ftables/3/4/
use super::raw::Handle;
use anyhow::{Result, ensure};

#[derive(PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct Grid {
    pub lon: Vec<f64>,
    pub lat: Vec<f64>,
}
impl Grid {
    pub fn read(h: &Handle<'_>, scan: u8, kind: &str) -> Result<Self> {
        ensure!(scan & 0x0f == 0, "GRIB scanningMode={scan} は未対応です");
        let nx = usize::try_from(h.long(c"Ni")?)?;
        let ny = usize::try_from(h.long(c"Nj")?)?;
        let count = usize::try_from(h.long(c"numberOfDataPoints")?)?;
        ensure!(
            nx > 0 && ny > 0 && nx.checked_mul(ny) == Some(count),
            "GRIB Ni={nx}, Nj={ny}, numberOfDataPoints={count}"
        );
        let west = h.double(c"longitudeOfFirstGridPointInDegrees")?;
        let east = h.double(c"longitudeOfLastGridPointInDegrees")?;
        let (w, e) = if scan & 128 == 0 {
            (west, east)
        } else {
            (east, west)
        };
        let eps = if h.long(c"edition")? == 1 {
            0.0011
        } else {
            0.0000011
        };
        let mut span = (e - w).rem_euclid(360.);
        if nx > 1 && span == 0. {
            // 経度の両端を重ねた格子と、交互走査で同じ経度に戻る矩形を区別。
            let dx = h.double(c"iDirectionIncrementInDegrees")?;
            let width = (nx - 1) as f64 * dx;
            span = if (width - 360.).abs() < eps * nx as f64 {
                360.
            } else {
                width
            };
            ensure!((0.0..=360.).contains(&span) && span > 0., "GRIB Δlon={dx}");
        }
        // GRIB1 は角度が 0.001° 単位。全球の格子間隔を丸めた値の累積を避ける。
        let global = 360. - 360. / nx as f64;
        if (span - global).abs() < eps {
            span = global;
        }
        let origin = if scan & 128 != 0 && (w - e).abs() < eps {
            e - span
        } else {
            w
        };
        let lon = linear(origin.rem_euclid(360.), span, nx);
        let first = h.double(c"latitudeOfFirstGridPointInDegrees")?;
        let last = h.double(c"latitudeOfLastGridPointInDegrees")?;
        let (south, north) = if scan & 64 != 0 {
            (first, last)
        } else {
            (last, first)
        };
        let lat = if kind == "regular_gg" {
            // N は赤道から極までの緯線数。一部分だけを収録した格子にも対応。
            let mut lat = h.gaussian()?;
            lat.reverse();
            let i = lat.iter().position(|x| (x - south).abs() < eps);
            let Some(slice) = i.and_then(|i| lat.get(i..i + ny)) else {
                anyhow::bail!("GRIB Gaussian lat={south}..{north}, Nj={ny}");
            };
            ensure!(
                (slice[ny - 1] - north).abs() < eps,
                "GRIB Gaussian lat={south}..{north}, Nj={ny}"
            );
            slice.to_vec()
        } else if ny > 1 && north == south && scan & 48 == 48 {
            let height = (ny - 1) as f64 * h.double(c"jDirectionIncrementInDegrees")?;
            linear(
                if scan & 64 == 0 {
                    north - height
                } else {
                    south
                },
                height,
                ny,
            )
        } else {
            ensure!(
                ny == 1 || north > south,
                "GRIB lat={south}..{north}, scanningMode={scan}"
            );
            linear(south, north - south, ny)
        };
        Ok(Self { lon, lat })
    }
}

fn linear(first: f64, span: f64, n: usize) -> Vec<f64> {
    let d = span / n.saturating_sub(1).max(1) as f64;
    (0..n).map(|i| first + d * i as f64).collect()
}

pub fn unpack(values: &[f64], nx: usize, ny: usize, scan: u8) -> Vec<f32> {
    let mut out = Vec::with_capacity(values.len());
    for y in 0..ny {
        let j = if scan & 64 != 0 { y } else { ny - 1 - y };
        for x in 0..nx {
            let i = if scan & 128 == 0 { x } else { nx - 1 - x };
            let (row, col, len) = if scan & 32 == 0 {
                (j, i, nx)
            } else {
                (i, j, ny)
            };
            let col = if scan & 16 != 0 && row % 2 != 0 {
                len - 1 - col
            } else {
                col
            };
            let v = values[row * len + col];
            out.push(if v == f64::MAX || !v.is_finite() {
                f32::NAN
            } else {
                v as f32
            });
        }
    }
    out
}
