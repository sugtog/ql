"""GRIB1/2、ctl、netCDF の同じ4次元格子と GRIB 固有の検証例を作る。

python tools/grib_samples.py
cargo test --offline --lib grib:: -- --include-ignored

性能試験用には、tools/fixtures.py --perf の実行後に --perf を付ける。
合成データの 1000 hPa、720 × 361 格子、124時刻を GRIB1/2 に変換する。

本体はこの Python 環境や生成物に依存しない。
"""
import argparse
import warnings
from datetime import datetime, timedelta
from pathlib import Path

import eccodes as ec
import netCDF4 as nc
import numpy as np

from fixtures import FILL, LON, P, field, grid

OUT = Path(".qa/grib")
LAT = np.arange(-90, 91, 30)
TIMES = [datetime(2024, 12, 31, 12) + timedelta(hours=6*k) for k in range(4)]


def message(edition, when, level, values, *, scan=0, **options):
    """i, j の正方向を東・北とし、走査順に従ってデータを並べる。"""
    lon = LON[::-1] if scan & 128 else LON
    lat = LAT if scan & 64 else LAT[::-1]
    data = values[::1 if scan & 64 else -1, ::-1 if scan & 128 else 1]
    if scan & 32:
        data = data.T
    if scan & 16:
        data = data.copy()
        data[1::2] = data[1::2, ::-1]
    g = ec.codes_grib_new_from_samples(f"regular_ll_pl_grib{edition}")
    attrs = dict(
        Ni=len(lon), Nj=len(lat),
        latitudeOfFirstGridPointInDegrees=float(lat[0]),
        longitudeOfFirstGridPointInDegrees=float(lon[0]),
        latitudeOfLastGridPointInDegrees=float(lat[-1]),
        longitudeOfLastGridPointInDegrees=float(lon[-1]),
        iDirectionIncrementInDegrees=30, jDirectionIncrementInDegrees=30,
        scanningMode=scan, dataDate=int(when.strftime("%Y%m%d")),
        dataTime=int(when.strftime("%H%M")), shortName="t",
        typeOfLevel="isobaricInhPa", level=int(level),
        bitmapPresent=int(np.any(data == FILL)), missingValue=float(FILL),
        bitsPerValue=24,
    )
    attrs.update(options)
    try:
        for key, value in attrs.items():
            ec.codes_set(g, key, value)
        ec.codes_set_values(g, data.astype(float).ravel())
        return ec.codes_get_message(g)
    finally:
        ec.codes_release(g)


def common(data):
    with nc.Dataset(OUT / "t.nc", "w") as ds:
        grid(ds, LON, LAT, np.arange(4)*6, hpa=P)
        with warnings.catch_warnings():
            warnings.filterwarnings("ignore", message="Setting the shape on a NumPy array", category=DeprecationWarning)
            field(ds, "t", ("time", "plev", "lat", "lon"))[:] = data

    data.astype("<f4").tofile(OUT / "t.dat")
    (OUT / "t.ctl").write_text(
        "dset ^t.dat\noptions little_endian\nundef -9999\n"
        "xdef 12 linear 0 30\nydef 7 linear -90 30\n"
        "zdef 3 levels 1000 925 850\ntdef 4 linear 12Z31dec2024 6hr\n"
        "vars 1\nt 3 99 Temperature [K]\nendvars\n"
    )

    # 実際の格納順を時刻降順、気圧昇順にして初期表示の整列も照合する。
    for edition in [1, 2]:
        with (OUT / f"t.grib{edition}").open("wb") as out:
            for t in reversed(range(4)):
                for z in reversed(range(3)):
                    out.write(message(edition, TIMES[t], P[z], data[t, z]))


def cases(a):
    for edition in [1, 2]:
        # 複数の走査方向を1ファイルに混ぜ、同じ欠測位置になることを検査する。
        with (OUT / f"scan.grib{edition}").open("wb") as out:
            for mode in range(0, 256, 32 if edition == 1 else 16):
                out.write(message(edition, TIMES[0]+timedelta(hours=mode//16), P[0], a, scan=mode))
        with (OUT / f"fc.grib{edition}").open("wb") as out:
            for t in [0, 1]:
                for end in [6, 12]:
                    options = {"dataType": "fc"} if edition == 1 else {"typeOfGeneratingProcess": 2}
                    out.write(message(edition, TIMES[t], P[0], a, step=end, **options))
            out.write(message(edition, TIMES[0], P[0], a, stepType="accum", stepRange="6-12"))
            out.write(message(edition, TIMES[0], P[0], a, stepUnits=0, step=30))
        odd = a.copy()
        odd[1, 1] = 9999  # ecCodes の既定の欠測表現と同じ値でも有効
        (OUT / f"mask.grib{edition}").write_bytes(
            message(edition, TIMES[0], P[0], odd)
            + message(edition, TIMES[1], P[0], np.full_like(a, FILL))
            + message(edition, TIMES[2], P[0], np.full_like(a, 9999))
        )

        month = {"indicatorOfUnitOfTimeRange": 3, "P1" if edition == 1 else "forecastTime": 1}
        (OUT / f"levels.grib{edition}").write_bytes(
            message(edition, datetime(2024, 2, 1), 50, a, typeOfLevel="isobaricInPa", **month)
            + message(edition, datetime(2024, 2, 1), 850, a, **month)
            + message(edition, TIMES[0], 0, a, typeOfLevel="isobaricLayer",
                      topLevel=50 if edition == 1 else 500,
                      bottomLevel=85 if edition == 1 else 850)
        )

    with (OUT / "members.grib2").open("wb") as out:
        for member in [1, 2]:
            for name in ["u", "v"]:
                out.write(message(2, TIMES[0], P[0], a, shortName=name,
                                  productDefinitionTemplateNumber=1,
                                  perturbationNumber=member, typeOfGeneratingProcess=4))

    # ヘッダーを共有する2フィールドを同じメッセージに収める。
    h = ec.codes_grib_multi_new()
    for name in ["u", "v"]:
        g = ec.codes_new_from_message(message(2, TIMES[0], P[0], a if name == "u" else -a.clip(min=0), shortName=name))
        ec.codes_grib_multi_append(g, 4, h)
        ec.codes_release(g)
    with (OUT / "wind.grib2").open("wb") as out:
        ec.codes_grib_multi_write(h, out)
    ec.codes_grib_multi_release(h)

    for name in ["regular_gg_pl_grib1", "regular_gg_pl_grib2", "reduced_gg_pl_grib2", "rotated_ll_pl_grib2"]:
        g = ec.codes_grib_new_from_samples(name)
        (OUT / name.replace("_grib", ".grib")).write_bytes(ec.codes_get_message(g))
        ec.codes_release(g)


def performance():
    with nc.Dataset(".qa/fixtures/perf.nc") as ds:
        assert ds["plev"][0] == 100000
        stamp = nc.num2date(ds["time"][:], ds["time"].units)
        for ed in [1, 2]:
            g = ec.codes_grib_new_from_samples(f"regular_ll_pl_grib{ed}")
            attrs = dict(
                Ni=720, Nj=361, latitudeOfFirstGridPointInDegrees=90,
                longitudeOfFirstGridPointInDegrees=0, latitudeOfLastGridPointInDegrees=-90,
                longitudeOfLastGridPointInDegrees=359.5, iDirectionIncrementInDegrees=0.5,
                jDirectionIncrementInDegrees=0.5, scanningMode=0, shortName="t",
                typeOfLevel="isobaricInhPa", level=1000, bitmapPresent=1,
                missingValue=float(FILL), bitsPerValue=16,
            )
            for key, value in attrs.items():
                ec.codes_set(g, key, value)
            with (OUT / f"perf.grib{ed}").open("wb") as f:
                for i, t in enumerate(stamp):
                    ec.codes_set(g, "dataDate", int(t.strftime("%Y%m%d")))
                    ec.codes_set(g, "dataTime", int(t.strftime("%H%M")))
                    plane = ds["t"][i, 0].astype(float).filled(FILL)
                    ec.codes_set_values(g, plane.ravel())
                    ec.codes_write(g, f)
            ec.codes_release(g)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--perf", action="store_true")
    args = parser.parse_args()
    OUT.mkdir(parents=True, exist_ok=True)
    t, z, j, i = np.indices((4, 3, 7, 12))
    a = 260 + 4*t - 10*z + 2*j + i/4
    a[0, 0, 1, 2] = FILL
    a[3, 2, 3, 3] = 380
    common(a)
    cases(a[0, 0])
    print(f"{OUT}: {a.size} values per format, {(a == FILL).sum()} missing.")
    if args.perf:
        performance()
