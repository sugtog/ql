![Viloka](assets/banner.png)

[日本語](README.ja.md)

**Viloka** is a fast, lightweight viewer for gridded weather, climate and ocean data on macOS and Linux. It combines a modern graphical interface with Unix-style commands and keyboard shortcuts.

Use `vl` for a **quick look over SSH**. The server reads your netCDF, GRIB or GrADS grid files and runs the calculations. You see the plot on your laptop without downloading the dataset or setting up X11 forwarding. You can also open local files.

You can inspect derived fields as easily as the original data. For example, open specific humidity and enter `integral lev 1000..500` to map the water vapor content between 1000 and 500 hPa in kg m⁻², without creating an intermediate file.

[Install](#install) · [Quick start over SSH](#quick-start-over-ssh) · [Maps and sections](#maps-and-sections) · [Analysis](#analysis) · [Commands and shortcuts](#commands-and-shortcuts)

![Opening ERA5 data over SSH, overlaying wind on humidity, integrating a layer, plotting anomalies, filtering a section and inspecting a time series](assets/demo/en.gif)

## Features

- **Use the GUI or the command line.** Every plotting and calculation command available for your view works in both the plot window and the `vl>` prompt. To see departures from climatology, click **Anomaly** in the **Analysis** menu, press **Ctrl+A** or type `anomaly`.
- **Explore any pair of axes.** Choose two of the available axes from longitude, latitude, time and vertical level. Drag to zoom on a map, follow a vertical profile through time or average over a latitude band to track a signal across longitudes.
- **Start with automatic colors.** Viloka selects a colormap for the variable and sets the range and interval from the data. Anomalies use contrasting colors on either side of zero. You can change the palette and levels or let the scale follow the selected region.
- **Compute a field with one command.** Display a climatology, take a gradient, integrate a layer or apply a filter. For wind, calculate convergence, divergence or curl. Viloka reuses loaded grids and runs large jobs in parallel when resources permit.

### How Viloka compares

Viloka bridges the gap between a file viewer and a general-purpose analysis system. One command installs it on each machine. You can then check a derived field without writing a script.

| Task | When to use Viloka | When another tool is a better fit |
|---|---|---|
| Browse a time sequence | Step through a remote dataset over SSH and switch from a map to a filtered section. | [Ncview](https://manpages.debian.org/unstable/ncview/ncview.1.en.html) is a simple choice for looping through netCDF slices in X11. It caches frames for replay. |
| Make a map | Start with automatic colors, contour intervals and units, then adjust them in the plot window. | [Panoply](https://www.giss.nasa.gov/tools/panoply/) offers over 200 projections compared with nine in Viloka, plus THREDDS and OPeNDAP catalog browsing. |
| Calculate a field | Switch between a field, its climatology and its anomalies in the same window. | [GrADS](https://github.com/j-m-adams/GrADS) offers more flexibility for custom formulas, nested expressions and scripted analyses. |

## Install

Run this line in a terminal on macOS or Linux. **For SSH, install Viloka on your laptop and on each data server.**

```sh
curl -fsSL https://github.com/sugtog/viloka/releases/latest/download/get.sh | sh
```

The installer selects the build for your machine, installs `~/.local/bin/vl` and adds the directory to your shell's search path. No administrator privileges are needed. If another program already uses `vl` on your path or at the install location, the installer stops without replacing it.

**Open a new terminal or reconnect over SSH** to use `vl`.

## Quick start over SSH

Replace `lab` with your SSH host or alias and the example paths with files on that server.

### Open a file from your laptop

Run this command on your laptop to open a remote file in a local window. No display service is needed.

```sh
vl lab:/data/era5/q.nc
```

### Work from a server shell

If you usually log in first, set up automatic display **on your laptop** once per server. This starts a local display service and adds a host-specific entry to `~/.ssh/config`.

```sh
vl setup lab
ssh lab
```

**On the server**, open the fields you want to explore. This example uses specific humidity (`q`) and the eastward and northward wind components (`u`, `v`).

```sh
cd /data/era5
vl q.nc u.nc v.nc
```

### Explore the map

Keep the SSH connection open. Type commands in the plot window or at the server's `vl>` prompt and press **Enter**.

1. Select `q` in the window, then type `wind u v` to overlay wind vectors.
2. Type `lev 850` to select 850 hPa. Press **→** to step forward in time.
3. Drag over a region to zoom in. Use `save map.png` to save the result on your laptop.
4. Press **q** on an empty line to return to the server shell.

### SSH options

- **Files and output.** `add` browses the server from the directory where you started Viloka. `!pwd` and other shell commands run on the server. `save destination` switches the output location between laptop and server.
- **Already logged in.** If Viloka is waiting for a display, leave it running. In another terminal on your laptop, run `vl attach lab` or `vl attach lab ID` using the displayed session ID.
- **Jump hosts.** Use the final server's alias with `ProxyJump`. Only the two endpoints need Viloka. Automatic display requires OpenSSH support for `Match sessiontype` and Unix socket forwarding. If unavailable, open the file directly from your laptop.
- **Manage setup.** Run `vl setup lab --remove` on the laptop to remove the entry. Add `--dry-run` to either setup command to preview changes.

## Data sources

Viloka reads netCDF, GRIB1/2 and GrADS files (`.ctl` with binary data). Longitude and latitude coordinates must be one-dimensional.

| Source | Run in the shell |
|---|---|
| Local files | `vl t.nc` or `vl 'era5_{q,u,v}_*.nc'` |
| Dataset registered in `~/.config/viloka/data.toml` | `vl -d era5` to choose fields, or `vl -d q,u,v era5` |
| Public ERA5 on Google Cloud | `vl -g era5` for the latest 24 finalized hours, or `vl -g era5 t 2022-12-31T00:00Z..2023-01-01T00:00Z` |
| Dataset or cloud access through a server | `vl lab: -d q,u,v era5` or `vl lab: -g era5 t 2022-12-31T00:00Z` |

For public ERA5, use `final` for the finalized record or `all` to include provisional data. You can also name fields with `--vars` (or `--var`, `--field`) and specify `--time TIME` or `--range START END`. Run `vl --help` (`vl -h`, `vl help`) for launch options or `vl --version` for the installed version.

## Maps and sections

Use `axes X Y` to choose the horizontal and vertical axes. For example, `axes lat lev 135E #1` draws a north–south section along 135°E at the first time step.

Supply the remaining coordinates in **`lon`, `lat`, `time`, `lev` order**, skipping displayed or absent axes. A single value fixes a coordinate. A range averages over it. Omit the final `850` in the longitude–time example if the file has no level axis.

| Plot | Example for pressure-level data |
|---|---|
| Longitude–latitude map | `axes lon lat #1 850` at the first time step and 850 hPa |
| Longitude–pressure section | `axes lon lev 5S..5N #1` averaged over the equatorial belt |
| Latitude–pressure section | `axes lat lev 135E #1` along 135°E |
| Time–pressure section | `axes time lev 135E 35N` at a point |
| Longitude–time section | `axes lon time 5S..5N 850` averaged from 5°S to 5°N |
| Time–latitude section | `axes time lat 120E..150E 850` averaged from 120°E to 150°E |

Use `transpose` to swap axes, `log` for a logarithmic vertical axis, `reverse` to reverse time and `axes map` to return to the previous map.

### Filter a longitude–time section

To reproduce the Hovmöller diagram in the demo, open daily specific humidity at 850 hPa from 7 March 2017 through 25 December 2018. The following commands average over 5°S–5°N and isolate variations with periods of 20–100 days.

On a time axis, `time` narrows the display to January–February 2018 while keeping 300 days on each side for the filter.

```text
lon 30 210; axes lon time 5S..5N 850
time 2018-01 2018-02
filter time lanczos bandpass 20d 100d
save hov.png
```

## Analysis

Type a command and press **Enter**, or open `analysis` to choose an operation. The examples are independent. Use `analysis off` to clear a mean, integral or derivative.

| Task | Examples |
|---|---|
| Climatology and anomalies | `clim` toggles the climatological mean. `anomaly` subtracts it from the field. `baseline 1991 2020` sets the reference years (the default). Each grid point needs valid data in at least two years. `smooth` toggles daily climatology smoothing. `save-clim` saves these settings. |
| Average or integrate | `mean lat 5S..5N`, `mean time #1..#8`, `integral lev 1000..500`. Pressure-level means use layer thickness as weights. For specific humidity, Viloka integrates with pressure in Pa and divides by gravity to give water mass per unit area in kg m⁻². Use `unit mm` for equivalent water depth. |
| Gradients | `gradient lon` and `gradient lat` give eastward and northward derivatives per meter. `gradient mag` gives the horizontal magnitude. Use `gradient lev` or `gradient time` for vertical or time derivatives. |
| Wind diagnostics | `convergence u v`, `divergence u v` and `curl u v` give horizontal convergence, divergence and relative vorticity. |
| Resampling | `resample 1d mean` takes daily means and `resample 1mo sum` adds samples by month. `resample mean` and `resample sum` prompt for an interval. Reset with `resample off`. For totals from rates, use `integral time #1..#24`. |
| Filtering | `filter time lanczos bandpass 20d 100d` or `filter space lon butterworth lowpass 1000km`. Choose `lowpass`, `highpass` or `bandpass` for `time`, `space`, `space lon` or `space lat`. Use `filter off time` to clear the time filter or `filter off` to clear all filters. |

## Commands and shortcuts

Press **Enter** on an empty line or right-click the plot for `menu`. Type `help` for actions available in the current view. Open a group directly with `view`, `map`, `plot`, `sections`, `analysis` or `prefs`. Use `language en` or `language ja` to switch interface language.

### Keyboard shortcuts

Use these keys when the command line is empty.

| Keys | Action | Keys | Action |
|---|---|---|---|
| **Ctrl+O** / **+** | Variables (`vars`) / layers (`layers`) | **Ctrl+S** | Export (`save`) |
| **Ctrl+T** / **Ctrl+E** | Time (`time`) / level (`lev`) | **Ctrl+G** | Projection (`proj`) |
| **Ctrl+X** / **Ctrl+Y** | Axes (`axes`) / time series (`ts`) | **Ctrl+W** | Reset extent (`world`) |
| **Ctrl+Q** / **Ctrl+R** | Colormap (`cmap`) / range (`range`) | **Ctrl+U** | Units (`unit`) |
| **Ctrl+C** / **Ctrl+A** | Climatology (`clim`) / anomaly (`anomaly`) | **Space** | Play or pause (`play`) |
| **Ctrl+B** / **Ctrl+F** | Previous / next view (`back`, `forward`) | **c** | Restore the initial plot |
| **← →** / **↑ ↓** | Step through time / levels, or move the reference line on a displayed axis | **q** / **Ctrl+D** | Quit |

**Ctrl+C interrupts an operation in progress.** It toggles climatology only at an idle, empty prompt. During startup, **Esc** or **q** also cancels opening the file.

### Mouse and window controls

- **Drag** to zoom. **Hover** to read values. **Click** to pin a point, move it with the arrow keys and press **Enter** for its time series. **Shift+click** opens the series directly. Hold an arrow key to repeat. **Esc** cancels a selection or clears a reference line.
- Click the time, level or colorbar to change it. Scroll to step through time, or scroll over the level label to change levels. Confirm the time slider with **Enter**. The level slider applies on release.
- Outside full screen, use **Cmd** or **Ctrl** with **+**, **=** or **−** to resize the window. On macOS, **Ctrl+click** also opens the context menu. **Cmd+W** or **Cmd+Q** closes the window (**Super+W** or **Super+Q** on Linux).

### Command reference

<details>
<summary>Coordinates, playback and time series</summary>

| Task | Commands |
|---|---|
| Select coordinates | `lev 850` (`plev` is an alias), `time latest`, `time #-1`. Use `index 0` or `index 1` (default) to choose the first index. Negative indices count from the end. |
| Select endpoints | `first` / `last`, `min` / `max`, `earliest` / `latest`, `westernmost` / `easternmost`, `southernmost` / `northernmost`, `bottom` / `top`. On a displayed longitude or latitude axis, specify a range. A single value selects a fixed coordinate on a section. |
| Specify ranges | Use `..`, `:` or `~` with either end optional, as in `time #100:`, `time :#500` or `lon all`. `time 2018-01` selects the first step of that month. `time 2010 2020` runs from the first available step of 2010 through the last of 2020. |
| Set the extent | `lon 120 150; lat 25 55` or `region 120 150 25 55`. `fit` fits a map to the grid. `zoom` selects section or series bounds. `world` resets the extent. |
| Set the period | A `time` range zooms a time axis or limits playback on a map. `time all` resets it. `period` changes the data subset even on a time axis. `period all` restores the full record. |
| Play frames | `playback #1 #8 5fps` sets the interval and speed. On eligible unfiltered PlateCarree maps of public ERA5, `buffer 60` or `buffer -60` preloads up to 60 frames forward or backward (limit 240). |
| Inspect and plot | `inspect` selects a point by coordinates. `ts here` uses the last point inspected. `ts point` starts a click selection and `ts area` a drag selection. While selecting, press **Enter** to type coordinates or right-click to cancel. You can also use `ts coords` (alias `coords`). Try `ts 135E 35N 850` or `ts 120E..150E 5S..5N 850`. |

</details>

<details>
<summary>Variables, layers, maps and colors</summary>

| Task | Commands |
|---|---|
| Choose data | `datasets` lists registered datasets. For file inputs, `add` opens a file browser. `details` shows metadata. `vars q`, `vars u v` and `vars q u v` select a scalar, wind alone or both. |
| Combine fields | `main q` changes the main field. `overlay u` adds contours and `wind u v` adds arrows. Use `overlay off` and `wind off` to remove them. In `layers`, choose whether to interpolate mismatched horizontal grids. |
| Style the plot | `style contourf`, `style pcolormesh` or `style contour`. For visible contours, `contour 0.7 blue off` sets width, color and labels. Click the label field or use **← →** to toggle it. |
| Draw vectors | With wind active, `vector 25 1.5 blue` sets spacing, length and color. Use `wind u w` on longitude–level sections or `wind v w` on latitude–level sections if `w` is vertical velocity. `vector vertical 2` doubles the vertical scale. |
| Set map options | Choose among nine projections with `proj`, for example `proj robinson`. `center` sets projection parameters. Use `land on`, `land off` or `land #333333` for the land mask. |
| Set grid lines | `grid on 1 blue off` sets lines, width, color and labels on any plot. Click the line or label switch to toggle it. `grid default` edits defaults and `grid save` saves the current settings. |
| Set colors | `cmap viridis`, `cmap reverse`, `cmap auto`. In the chooser, hover or use **↑ ↓** to preview, **Space** or the reverse button to flip the colors, then click or press **Enter** to apply. `palette` saves the choice for this variable and quantity. |
| Set the scale | `range -3.5 3.5 0.5` sets limits and step. `scale` opens the manual form. An interior boundary at zero merges the two adjacent intervals into one white band. `range auto` restores automatic levels. `range region` uses the current region, `range exact` scans all times and `range levels` toggles a common scale across levels. `autorange on` or `autorange off` controls rescaling on zoom. |
| Set units | `unit C`, `unit native` or `unit auto`. Use `unit interval` to specify the time span for energy–flux conversions. `math 2 -1` displays 2x − 1 after conversion. `math reset` clears the transformation. |

</details>

<details>
<summary>Commands, menus and text editing</summary>

- Type a command and press **Enter** (**Ctrl+M** in a terminal). Join commands with `;` or `|`. Put any command that opens a form last. A leading `!` sends the rest of the line to the shell. In the window, scroll through shell output with the wheel, **↑ ↓**, **Page Up/Down** or **Home/End**. Press **Esc** to close it.
- **Tab** and **Shift+Tab** cycle completions. **Ctrl+P** and **Ctrl+N** browse history or move through suggestions. **↑ ↓** do the same while typing. **Esc** or **Ctrl+C** cancels input.
- Type to narrow a menu, or scroll to browse. In a time or level list, type a value or `#index` and press **Enter**. Use **↑ ↓**, **Tab**, **Shift+Tab** or **Ctrl+P/N** to move and **Enter** or a click to choose. Use a listed shortcut or `:N` where shown. With an empty search, **← →** go back or select. **Esc** clears the search or goes back. Right-click to go back, click outside to dismiss an optional panel, or press **Ctrl+C** to close menus.
- In `add`, select a path with **↑ ↓**, complete it with **Tab** and open it with **Enter** or a click. In `details`, click a variable tab, use **Tab** or **Shift+Tab**, or press **← →** with an empty search. For large reads, select the confirmation row with **↓** and press **Enter**.
- While editing, use **← →** or **Ctrl+B/F** to move, **Home/End** or **Ctrl+A/E** for the ends, **Backspace** to erase left and **Delete** or **Ctrl+D** to erase right. In a command, **Ctrl+W** deletes the previous word. **Ctrl+U** clears to the start or clears a form field. **Ctrl+Q** clears to the end. Paste in the window with **Cmd+V** on Mac, **Ctrl+V** on Linux or **Shift+Insert**.

</details>

<details>
<summary>Export, saved views and preferences</summary>

- **Save a plot.** Use `save map.png` or `save section.pdf` for a still image. For animations, use `save h264 wind.mp4`, `save h265 wind.mp4` or `save wind.gif` with FFmpeg. Enter `save png`, `save pdf` or `save gif` to open a form. `batch time #1 #8 png` saves separate images. `batch` also accepts level ranges, PDF and an output directory.
- **Choose defaults.** `save theme dark` or `save theme light` changes the export background. For future exports use `save default theme light` or `save default theme dark` and `save default destination local` or `save default destination remote`. `defaults` controls width, resolution, movie size and frame rate. Choose `codec h264`, `codec h265` or `codec gif`.
- **Recall settings.** `views` saves or reopens named plot settings. `prefs` includes `theme system`, `theme light`, `theme dark`, language and indexing.
- **Manage data.** `stats` recalculates statistics. `prepare` precomputes ranges for all levels. Set the cloud disk cache limit with `cache 512m`, `cache 1g`, `cache 2g`, `cache 5g`, `cache 10g` or `cache off`.

</details>

## Update or uninstall

Run `vl update` on your laptop and on each server. Use `vl update --dry-run` to preview the update.

To uninstall, first remove each automatic display entry with `vl setup lab --remove` on the laptop. Extract a [release archive](https://github.com/sugtog/viloka/releases/latest) and run `./install.sh --uninstall` in the extracted directory.

[Data and asset credits](NOTICE.md)
