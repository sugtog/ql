"""Rust 版の検収に使う合成 netCDF を生成し、再読して値を確認する。

python tools/fixtures.py                 # 小標本だけ
python tools/fixtures.py --perf          # 加えて 720×361×37×124 の気温
python tools/fixtures.py --hires         # 加えて 1440×721×3×8 の気温

出力先は .qa/fixtures/。実際の ERA5 や IMERG は使わない。各例の期待値は
関数の冒頭に記す。時刻と層の添字は時刻昇順・下層から上層へ0始まりとする。
"""
import argparse
import warnings
from datetime import datetime
from pathlib import Path
from zlib import crc32

import netCDF4 as nc
import numpy as np

FILL = np.float32(-9999)
LON = np.arange(0, 360, 30)
LAT = np.array([-90, -55, -10, 0, 10, 55, 90])
P = np.array([1000, 925, 850])
ORIGIN = "hours since 2024-12-31 12:00:00"
FIELDS = {
    "t": ("air_temperature", "K"),
    "u": ("eastward_wind", "m s-1"),
    "v": ("northward_wind", "m s-1"),
    "q": ("specific_humidity", "kg kg-1"),
    "rain": ("precipitation_flux", "mm/hr"),
}


def axis(ds, name, values, coord, units, standard_name, **attrs):
    ds.createDimension(name, len(values))
    var = ds.createVariable(name, "f8", (name,))
    var.setncatts(dict(axis=coord, units=units, standard_name=standard_name, **attrs))
    var[:] = values


def grid(ds, lon, lat, times, *, units=ORIGIN, calendar="standard", hpa=None):
    ds.title = "Synthetic data for Viloka validation"
    ds.Conventions = "CF-1.10"
    axis(ds, "time", times, "T", units, "time", calendar=calendar)
    if hpa is not None:
        axis(ds, "plev", np.asarray(hpa) * 100, "Z", "Pa", "air_pressure", positive="down")
    axis(ds, "lat", lat, "Y", "degrees_north", "latitude")
    axis(ds, "lon", lon, "X", "degrees_east", "longitude")


def field(ds, name, dims, **options):
    standard_name, units = FIELDS[name]
    var = ds.createVariable(name, "f4", dims, fill_value=FILL, **options)
    var.standard_name = standard_name
    var.units = units
    return var


def weather(root):
    """A = 260 + 4t − 10z + 2j + i/4 K（j は南から、i は0°E から）。

    1000 hPa の値域は 260〜286.75 K。最終時刻・850 hPa・0°・90°E だけ
    380 K。最初の1000 hPa・55°S・60°E は欠測。u,v は東・北・西・南へ
    10 m/s の順で変わり、u 成分だけ1格子欠測。q は0.001〜0.007 kg/kg。
    """
    t, z, j, i = np.indices((4, 3, 7, 12))
    data = {
        "t": 260 + 4*t - 10*z + 2*j + i/4,
        "u": np.array([10., 0., -10., 0.])[t],
        "v": np.array([0., 10., 0., -10.])[t],
        "q": (1 + j) * 0.001,
    }
    data["t"][0, 0, 1, 2] = FILL
    data["t"][3, 2, 3, 3] = 380
    data["u"][0, 0, 3, 3] = FILL

    def write(stem, names, times, reverse=False):
        # 月別ファイルの一方は軸と次元順を反転。結合して同じ場になることを検査。
        step = -1 if reverse else 1
        time_idx = np.asarray(times)[::step]
        dims = ("time", "plev", "lat", "lon")
        if reverse:
            dims = ("time", "plev", "lon", "lat")
        with nc.Dataset(root / f"{stem}.nc", "w") as ds:
            grid(ds, LON, LAT[::step], 6*time_idx, hpa=P[::step])
            for name in names:
                a = data[name][time_idx, ::step, ::step, :]
                field(ds, name, dims)[:] = a.swapaxes(-2, -1) if reverse else a

    for name in ["t", "uv", "uvq", "uvt"]:
        write(name, name, range(4), reverse=True)
    for name in "uvt":
        write(f"era5_{name}_202412", name, [0, 1], reverse=True)
        write(f"era5_{name}_202501", name, [2, 3])

    with nc.Dataset(root / "t.nc") as ds:
        var = ds["t"]
        assert ds["time"][:].tolist() == [18, 12, 6, 0]
        assert ds["plev"][:].tolist() == [85000, 92500, 100000]
        a = var[:][::-1, ::-1, :, ::-1].swapaxes(-2, -1)
        np.testing.assert_array_equal(a.filled(FILL), data["t"])
        assert (a[:, 0].min(), a[:, 0].max()) == (260, 286.75)
        assert a.mask.sum() == 1 and a[-1, -1, 3, 3] == 380


def edge_cases(root):
    """定数場、全欠測、格納値域外と欠測値の判定、風向の周期境界、降水強度。"""
    dims = ("time", "lat", "lon")
    for name, value in [("constant", 273.25), ("missing", FILL)]:
        with nc.Dataset(root / f"{name}.nc", "w") as ds:
            grid(ds, LON, LAT, [0, 6])
            field(ds, "t", dims)[:] = value

    # 先頭行の有効値は250, 250.5, 252, 255 K。2行目の無効な4値はすべて欠測。
    with nc.Dataset(root / "packed.nc", "w", format="NETCDF3_CLASSIC") as ds:
        grid(ds, [0, 90, 180, 270], [-10, 10], [0])
        v = ds.createVariable("t", "i2", dims, fill_value=-32768)
        v.standard_name, v.units = FIELDS["t"]
        v.scale_factor, v.add_offset = 0.25, 250.0
        v.valid_range = np.array([0, 20], dtype=np.int16)
        v.missing_value = np.int16(9)
        v.set_auto_maskandscale(False)
        v[:] = [[[0, 2, 8, 20], [-32768, 9, -1, 21]]]
    with nc.Dataset(root / "packed.nc") as ds:
        a = ds["t"][:]
        np.testing.assert_array_equal(a.compressed(), [250, 250.5, 252, 255])
        assert a.mask.sum() == 4

    # 品質フラグと座標境界を含むが、描画対象は雨だけ。48コマ、1日で全24 mm の格子も含む。
    with nc.Dataset(root / "rain.nc", "w") as ds:
        grid(ds, LON, LAT, np.arange(48) / 2, units="hours since 2025-01-01 00:00:00")
        ds.createDimension("nv", 2)
        b = ds.createVariable("time_bounds", "f8", ("time", "nv"))
        b[:] = np.column_stack((np.arange(48), np.arange(1, 49))) / 2
        ds["time"].bounds = b.name
        qc = ds.createVariable("quality", "i1", dims)
        qc.flag_values, qc.flag_meanings = np.array([0, 1], dtype="i1"), "good missing"
        v = field(ds, "rain", dims)
        v.ancillary_variables = qc.name
        v.cell_methods = "time: mean"
        a = np.array([0, 0.2, 1, 5, 10, 20, 30, 50, 80, 150, FILL, 1.1])
        v[:] = np.broadcast_to(a, v.shape)
        qc[:] = np.broadcast_to(a == FILL, qc.shape)
    with nc.Dataset(root / "rain.nc") as ds:
        assert ds["rain"][:, 0, 2].sum() * 0.5 == 24
        assert ds["rain"][:].mask.sum() == 48*len(LAT)

    with nc.Dataset(root / "direction.nc", "w") as ds:
        grid(ds, [0, 90, 180, 270], [-10, 10], [0])
        v = ds.createVariable("direction", "f4", dims)
        v.standard_name, v.units = "wind_from_direction", "degree"
        v[:] = [[[359, 1, 90, 270], [359, 1, 90, 270]]]

    # 不正な入力。緯度・経度が2次元のため、初版では明示的な診断を期待する。
    with nc.Dataset(root / "curved.nc", "w") as ds:
        ds.createDimension("y", 2)
        ds.createDimension("x", 3)
        for name, units, coord in [("lat", "degrees_north", [[0, 1, 2], [10, 11, 12]]),
                                    ("lon", "degrees_east", [[0, 10, 20], [1, 11, 21]])]:
            v = ds.createVariable(name, "f8", ("y", "x"))
            v.standard_name, v.units = ("latitude" if name == "lat" else "longitude"), units
            v[:] = coord
        v = field(ds, "t", ("y", "x"))
        v.coordinates = "lat lon"
        v[:] = 276.


def climate(root):
    """2018〜2021年。基準期間の有効年は2018〜2020年だけ。

    15°S・0°E の00 UTC の気候値は2月28日が8、3月1日が12、ほかは10 °C。
    2月29日は実値13、前後日を補間した気候値10、偏差3。6時間値は時刻を加算。
    15°S の東に続く格子で2月28日の有効年数を0,1,2年とし、2年の平均は4。
    """
    for name, hours, calendar in [("daily", 24, "standard"), ("sixhour", 6, "standard"),
                                   ("noleap", 24, "noleap"), ("day360", 24, "360_day")]:
        units = "hours since 2018-01-01 00:00:00"
        stop = nc.date2num(datetime(2022, 1, 1), units, calendar)
        time = np.arange(0, stop, hours)
        dates = nc.num2date(time, units, calendar)
        monthday = np.array([100*d.month + d.day for d in dates])
        year = np.array([d.year for d in dates])
        hour = np.array([d.hour for d in dates])
        base = np.select([monthday == 228, monthday == 301, monthday == 229], [8, 12, 13], 10)
        values = base + hour + np.select([year == 2021, monthday == 229], [50, 0], 2*(year-2019))
        a = values[:, None, None] + np.arange(12).reshape(3, 4)
        a[monthday == 228, 0, 1:] = FILL
        a[(monthday == 228) & (year == 2020), 0, 2] = 5
        for y, v in [(2018, 2), (2020, 6)]:
            a[(monthday == 228) & (year == y), 0, 3] = v
        with nc.Dataset(root / f"{name}.nc", "w") as ds:
            grid(ds, [0, 90, 180, 270], [-15, 0, 15], time, units=units, calendar=calendar)
            v = field(ds, "t", ("time", "lat", "lon"))
            v.units = "degC"
            v.cell_methods = "time: mean" if hours == 24 else "time: point"
            v[:] = a
        with nc.Dataset(root / f"{name}.nc") as ds:
            v = ds["t"][:]
            def ref(day):
                return v[(year < 2021) & (monthday == day) & (hour == 0), 0, :]
            np.testing.assert_array_equal(ref(228).count(axis=0), [3, 0, 1, 2])
            np.testing.assert_array_equal(ref(228).mean(axis=0).compressed(), [8, 5, 4])
            assert ref(301)[:, 0].mean() == 12
            assert len(ref(229)) == {"standard": 1, "noleap": 0, "360_day": 3}[calendar]
            if calendar == "standard":
                assert ref(229)[0, 0] == 13


def means(root):
    """2軸一括平均は3 K、2期間の気候値は暦月ごとに month+1 K。"""
    with nc.Dataset(root / "mean.nc", "w") as ds:
        grid(ds, [60, 90], [-5, 5], [0, 6], hpa=[1000, 850])
        var = field(ds, "t", ("time", "plev", "lat", "lon"))
        values = np.array([[1, FILL], [3, 5]])
        a = np.broadcast_to(values, var.shape).copy()
        a[1] += 10
        a[:, 1] += 20
        a[:, :, 0, 1] = FILL
        var[:] = a
    with nc.Dataset(root / "mean.nc") as ds:
        np.testing.assert_array_equal(ds["t"][:].mean(axis=(2, 3)), [[3, 23], [13, 33]])

    # 2019〜2020年の月平均。閏年2月も1年分と数える。
    dates = [datetime(y, m, 1) for y in (2019, 2020) for m in range(1, 13)]
    dates.append(datetime(2021, 1, 1))
    units = "days since 2019-01-01"
    edges = nc.date2num(dates, units)
    with nc.Dataset(root / "monthly.nc", "w") as ds:
        grid(ds, [60, 90], [-5, 5], edges[:-1], units=units)
        ds.createDimension("nv", 2)
        b = ds.createVariable("time_bounds", "f8", ("time", "nv"))
        b[:] = np.column_stack((edges[:-1], edges[1:]))
        ds["time"].bounds = b.name
        v = field(ds, "t", ("time", "lat", "lon"))
        v.cell_methods = "time: mean"
        values = np.array([d.month + 2*(d.year-2019) for d in dates[:-1]])
        v[:] = np.broadcast_to(values[:, None, None], v.shape)
    with nc.Dataset(root / "monthly.nc") as ds:
        np.testing.assert_array_equal(ds["t"][:, 0, 0].reshape(2, 12).mean(axis=0), np.arange(2, 14))


def perf(root, hires=False):
    """全時刻・全層を書き込む。欠測は各面63個、最終時刻だけ0°・90°E が極大。

    幅0.5°の基準格子で時間軸は2025年1月の6時間ごと。00 UTC、1000 hPa、
    0°・0°E は300 K。最終時刻の0°・90°E は1000 hPa で330 K、最上層で380 K。
    """
    hpa = [1000, 975, 950, 925, 900, 875, 850, 825, 800, 775, 750, 700, 650, 600,
           550, 500, 450, 400, 350, 300, 250, 225, 200, 175, 150, 125, 100, 70, 50,
           30, 20, 10, 7, 5, 3, 2, 1]
    if hires:
        hpa = [1000, 925, 850]
    nx, ny, nt = (1440, 721, 8) if hires else (720, 361, 124)
    path = root / ("hires.nc" if hires else "perf.nc")
    lon, lat = np.arange(nx) * (360 / nx), np.linspace(90, -90, ny)
    x, y = np.deg2rad(lon[None, :]), np.deg2rad(lat[:, None])
    temp_z = np.interp(hpa, [1, 100, 1000], [-60, -80, 0])[:, None, None].astype("f4")
    checksum = 0
    with nc.Dataset(path, "w") as ds:
        grid(ds, lon, lat, 6*np.arange(nt), units="hours since 2025-01-01", hpa=hpa)
        v = field(ds, "t", ("time", "plev", "lat", "lon"), compression="zlib",
                  complevel=1, shuffle=True, chunksizes=(1, 1, ny, nx))
        for n in range(nt):
            # 時間とともに東進する滑らかな温度傾度と波。格納精度は 1/64 K。
            phase = x - n*np.pi/48
            front = np.tanh(11*(y - 0.12*np.sin(4*phase)))
            surface = 300 - 57*np.sin(y)**2 + (6*front + 3*np.sin(3*phase))*np.cos(y)
            a = temp_z + surface.astype("f4")
            np.rint(a*64, out=a)
            a /= 64
            a[:, 30:37, 80:89] = FILL
            if n == nt-1:
                a[0, ny//2, nx//4] = 330
                a[-1, ny//2, nx//4] = 380
            v[n] = a
            checksum = crc32(a, checksum)
    with nc.Dataset(path) as ds:
        v = ds["t"]
        v.set_auto_mask(False)
        assert v.shape == (nt, len(hpa), ny, nx)
        assert v.chunking() == [1, 1, ny, nx]
        assert v.filters()["zlib"] and v.filters()["complevel"] == 1
        assert v[0, 0, ny//2, 0] == 300
        assert v[-1, 0, ny//2, nx//4] == 330
        assert v[-1, -1, ny//2, nx//4] == 380
        crc = 0
        for n in range(nt):
            a = v[n]
            assert np.all(np.sum(a == FILL, axis=(1, 2)) == 63)
            crc = crc32(a, crc)
        assert crc == checksum
        print(f"{path} {v.shape}, {path.stat().st_size:,} bytes, decoded CRC32 {crc:08x}")


def main():
    # netCDF4 1.7.4 が配列書込時に内部で行う shape 代入の NumPy 2.5 警告に限る。
    warnings.filterwarnings("ignore", "Setting the shape on a NumPy array has been deprecated",
                            DeprecationWarning)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=Path(".qa/fixtures"))
    parser.add_argument("--perf", action="store_true")
    parser.add_argument("--hires", action="store_true")
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    weather(args.out)
    edge_cases(args.out)
    climate(args.out)
    means(args.out)
    print(f"{args.out} 小標本を検証済み", flush=True)
    if args.perf:
        perf(args.out)
    if args.hires:
        perf(args.out, hires=True)


if __name__ == "__main__":
    main()
