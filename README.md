# ql

English · [日本語](README.ja.md)

**ql** is an interactive viewer for gridded weather and climate data on macOS and Linux. Open a field from the terminal, step through time and vertical levels, and switch between maps, cross sections, Hovmöller diagrams, and time series.

With data on a server, ql reads files and runs calculations there. The plot opens on your laptop. You can work from either the plot window or the SSH terminal.

![Using ql over SSH to map ERA5 specific humidity and wind, integrate humidity, plot anomalies, save a filtered Hovmöller diagram, and inspect a time series](assets/demo/en.gif)

## Install

Run this line in a terminal. **For SSH, run it once on your laptop and once on each data server.**

```sh
curl -fsSL https://github.com/sugtog/viloka/releases/download/v0.2.1/get.sh | sh
```

The installer detects the operating system and CPU architecture. On Linux it also checks that glibc meets the minimum requirement. It installs `~/.local/bin/ql` and adds the directory to your login shell’s startup files. No administrator privileges are needed.

**Open a new terminal or reconnect over SSH** to use `ql` from any directory. In the current terminal, use `~/.local/bin/ql`.

<details>
<summary>Supported systems, libraries, and manual installation</summary>

Binary releases support Apple Silicon Macs and x86-64 Linux. All supported Linux distributions use the same archive. The [release page](https://github.com/sugtog/viloka/releases/tag/v0.2.1) lists the minimum glibc requirement. The installer uses `curl` and `tar`. Both machines need Cairo and FreeType. Install netCDF-C for netCDF files and ecCodes for GRIB on the machine that reads the data. FFmpeg is needed where you save animations. On a Mac with Homebrew, `brew install cairo freetype netcdf eccodes ffmpeg` provides these libraries and tools.

For offline installation, download the appropriate archive from [Releases](https://github.com/sugtog/viloka/releases/tag/v0.2.1), transfer it to the target machine, and extract it. Run `./install.sh` in the extracted directory, then `./install.sh --path` to configure the shell. To build from source, run the same installer with Rust, Cargo, a C compiler, pkg-config, and development files for Cairo and FreeType.

</details>

<details>
<summary>Shell startup files and custom paths</summary>

The installer uses `$SHELL` to select the startup files. For a different shell, use the manual installer and specify the shell, for example `./install.sh --path zsh`.

| Shell | Startup files |
|---|---|
| zsh | `.zshrc` under `$ZDOTDIR` if exported, otherwise under `$HOME` |
| bash | `~/.bashrc` and the first readable file among `~/.bash_profile`, `~/.bash_login`, and `~/.profile` (creates `~/.profile` if needed) |
| fish | `fish/config.fish` under `$XDG_CONFIG_HOME` or `~/.config` |
| sh, dash, ksh | `~/.profile` |
| tcsh, csh | `~/.tcshrc` if present for tcsh, otherwise `~/.cshrc` |

For a custom directory, set `PREFIX` to the same absolute path for both manual installation commands. Skip `--path` if you manage `PATH` yourself. On the server, a custom install directory must also be on the non-interactive shell's `PATH`. The default `~/.local/bin/ql` works even when the server skips its interactive startup files.

</details>

## Work over SSH

The examples use `lab` as the name you normally type after `ssh`. Substitute your own host name or SSH alias and a file that exists on the server. If you connect through a jump host, use the final server's alias with `ProxyJump`. Only the two endpoints need ql.

### Set up automatic display

**On the laptop**, run this once per server from a terminal in your desktop session.

```sh
ql setup lab
```

This starts a local display service and adds a block for `lab` to `~/.ssh/config`. It applies to new interactive logins. To remove it, run `ql setup lab --remove` on the laptop.

### Plot from an SSH session

**On the laptop**, connect to the server.

```sh
ssh lab
```

**On the server**, open a file.

```sh
cd /data/era5
ql t.nc
```

The plot opens on your laptop. Keep the SSH session open. Type `lev 850` in the plot window or at the server's `ql>` prompt, then press **→** to advance one time step. Press **q** on an empty line to return to the server shell.

### Open a file directly from the laptop

If you know the path, you can skip `ql setup` and open the file in a single command. Run this on the **laptop**.

```sh
ql lab:/data/era5/t.nc
```

### Files, commands, and output

| Action | Where it happens |
|---|---|
| `add`, `!pwd`, `!ls` | Browse files or run shell commands in the working directory on the server. |
| `save map.png` | Save on the laptop by default. |
| `save destination` | Switch between the laptop and server. Use `save default destination remote` or `save default destination local` to keep that choice for future sessions. |

### If the window does not open

- **Already logged in?** If ql is waiting for a display, leave it running and type `ql attach lab` in a second terminal on the laptop. If several sessions are waiting, use `ql attach lab ID` with the ID shown on the server.
- **Automatic display unavailable?** Setup requires a local OpenSSH client that supports `Match sessiontype` and a server that permits Unix socket forwarding. You can still open the file directly with `ql lab:/data/era5/t.nc`. Neither method requires X11 forwarding.

## Open local files and cloud data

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

## Update or uninstall

Run `ql update` on the laptop and again on each server. It downloads the latest stable build for that machine and replaces the executable in its existing installation directory. Your shell settings and ql preferences stay unchanged.

To uninstall, remove any automatic display entries on the laptop first. Download and extract a [release archive](https://github.com/sugtog/viloka/releases/tag/v0.2.1), then run `./install.sh --uninstall` in the extracted directory.

[Data and asset credits](NOTICE.md)
