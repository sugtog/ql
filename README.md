# <img src="assets/ql_logo.svg" alt="" width="44" height="44"> ql 1.0.0

English · [日本語](README.ja.md)

**ql** is an interactive viewer for gridded weather and climate data on macOS and Linux. Open a field from the terminal, step through time and vertical levels, and switch between maps, cross sections, Hovmöller diagrams, and time series.

![Selecting the 850 hPa level, zooming in on East Asia, and plotting an ERA5 temperature section and a time series in ql](assets/demo/en.gif)

## Install

Download the archive for your system and its `.sha256` file from [Releases](https://github.com/sugtog/ql/releases/tag/v1.0.0). On Linux, check your glibc version with `getconf GNU_LIBC_VERSION`.

| System | Archive |
|---|---|
| Apple Silicon Mac | `ql-1.0.0-aarch64-apple-darwin.tar.gz` |
| x86-64 Linux, glibc 2.35 or later | `ql-1.0.0-x86_64-unknown-linux-gnu.tar.gz` |
| x86-64 Linux, glibc 2.28–2.34 | `ql-1.0.0-x86_64-unknown-linux-gnu-glibc2.28.tar.gz` |

ql requires Cairo and FreeType. Use netCDF-C for netCDF files, ecCodes for GRIB, and FFmpeg for animations. On macOS, run `brew install cairo freetype netcdf eccodes ffmpeg`.

Verify the download with `shasum -a 256 -c FILE.tar.gz.sha256` (macOS) or `sha256sum -c FILE.tar.gz.sha256` (Linux). Run these commands from the extracted directory.

```sh
./install.sh
export PATH="$HOME/.local/bin:$PATH"
ql --version
```

To build from source, run the same installer with Rust, Cargo, a C compiler, pkg-config, and development files for Cairo and FreeType. To uninstall, run `./install.sh --uninstall`.

## Open a field

ql reads netCDF, GRIB1/2, and GrADS (`.ctl` plus binary data). Longitude and latitude must each be one-dimensional.

| Source | Shell command |
|---|---|
| Local file or files | `ql temperature.nc` or `ql 'era5_{t,u,v}_*.nc'` |
| Dataset registered in `~/.config/ql/data.toml` | `ql -d t era5` |
| ERA5 on Google Cloud, via `curl` | `ql -g era5 t 2022-12-31T00:00Z..2023-01-01T00:00Z` |

In the ERA5 example, type these commands in the plot window or at the `ql>` prompt to save a longitude–time diagram of 850 hPa temperature averaged over 10°S–10°N.

```text
axes lon time 10S..10N 850
save section.pdf
```

Enter `axes map` to return to the map. Press **Enter** on an empty line or right-click for the menu. Type `language en` for English or `help` for available commands.

## Explore the plot

| Task | Controls |
|---|---|
| Navigate | **← →** step through time, **↑ ↓** change levels, and **Space** toggles playback. Use `playback` for timing and `buffer` to preload frames. |
| Zoom | Drag or enter `lon 120 150; lat 25 55`. Use `fit` for the grid extent and `world` to reset the view. |
| Inspect | Hover to read values. Click to pin a point, move with the arrow keys, then press **Enter** for its time series. **Shift+click** opens it directly. Use `ts area` for a regional mean. |
| Change axes | `axes` selects two axes and fixes or averages the others. `transpose` swaps axes, `reverse` flips time, and `log` toggles a logarithmic vertical axis. |
| Recall a view | **Ctrl+B** goes back, **Ctrl+F** goes forward, and **c** restores the initial plot. Save plot settings with `views`. |
| Edit and quit | **Tab** completes input. **Ctrl+P** and **Ctrl+N** recall commands. **Esc** cancels a selection. **Ctrl+C** interrupts a running operation. Press **q** on an empty line to quit. |

Use coordinates (`lev 850`), indices (`time #1..#8`, one-based by default), or keywords (`time latest`). Ranges accept `..`, `:`, or `~` with either endpoint optional. A time range zooms a time axis or limits playback on a map. `time all` resets it.

## Display and analysis

| Task | Commands |
|---|---|
| Choose fields | Open datasets (`datasets`), add files (`add`), select variables (`vars`), or inspect metadata (`details`). Use `layers` or **+** to overlay contours and wind vectors, with optional interpolation onto the main grid. |
| Style the plot | `proj` offers nine projections. `center`, `land`, and `grid` control projection parameters, land masking, grid lines, and labels. `style`, `contour`, and `vector` control shading, lines, and arrows. |
| Set scales | Preview and reverse colormaps with `cmap`. Set limits and intervals with `range` or follow the selected region with `autorange on`. Use `unit` for unit conversion and `math` for a scale factor and offset. |
| Average and integrate | `mean` and `integral` accept longitude, latitude, vertical, or time intervals. Pressure-level means use layer thickness. For specific humidity, `integral lev 1000..500` gives water vapor mass per unit area in kg m⁻². |
| Compute derivatives | `gradient` computes spatial or time derivatives. `convergence u v`, `divergence u v`, and `curl u v` give horizontal convergence, divergence, and relative vorticity. Horizontal distances are in meters. |
| Resample and filter | `resample 1d mean` computes daily means. `sum` adds samples. To obtain precipitation totals from rates, use `integral time`. `filter` applies Lanczos or Butterworth low-pass, high-pass, or band-pass filters in time or space. |
| Compare with climatology | `clim` shows the climatological mean. `anomaly` subtracts it from the field. `baseline` sets the reference period (1991–2020 by default). Each grid point needs at least two valid years. `smooth` toggles smoothing of the daily climatology. |

## Export and preferences

- `save` exports PNG, vector PDF, MP4 (H.264 or H.265), or GIF. `batch` exports individual images by time or level. `defaults` and `codec` set export options.
- `prefs` controls language, theme, indexing, and plot defaults. `stats` recalculates statistics, `prepare` computes them for all levels, and `cache` limits disk use for cloud data.

## Work over SSH

Install the same release on both machines. Run `ql host:/data/t.nc` locally to open a remote file. For interactive SSH logins, run `ql setup host` on the display computer first (OpenSSH 10.0 or later). Use `ql attach host` to connect to a waiting session.

The remote host reads data, computes fields, and runs shell commands such as `!pwd`. Plots open locally. `save destination` switches between local and remote output.

[Data and asset credits](NOTICE.md)
