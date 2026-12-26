# ql

English · [日本語](#日本語)

**ql** is a fast, lightweight viewer for gridded weather and climate data on macOS and Linux. It combines a modern graphical interface with Unix-style commands and keyboard shortcuts.

ql is designed for a **quick look over SSH**. The server reads your netCDF, GRIB or GrADS grid files and runs the calculations. You see the plot on your laptop without downloading the dataset or setting up X11 forwarding. You can also open local files.

You can inspect derived fields as easily as the original data. For example, open specific humidity and enter `integral lev 1000..500` to map the water vapor content between 1000 and 500 hPa in kg m⁻², without creating an intermediate file.

[Install](#install) · [Quick start over SSH](#quick-start-over-ssh) · [Maps and sections](#maps-and-sections) · [Analysis](#analysis) · [Commands and shortcuts](#commands-and-shortcuts)

![Opening ERA5 data over SSH, overlaying wind on humidity, integrating a layer, plotting anomalies, filtering a section and inspecting a time series](assets/demo/en.gif)

## Features

- **Use the GUI or the command line.** Every plotting and calculation command available for your view works in both the plot window and the `ql>` prompt. To see departures from climatology, click **Anomaly** in the **Analysis** menu, press **Ctrl+A** or type `anomaly`.
- **Explore any pair of axes.** Choose two of the available axes from longitude, latitude, time and vertical level. Drag to zoom on a map, follow a vertical profile through time or average over a latitude band to track a signal across longitudes.
- **Start with automatic colors.** ql selects a colormap for the variable and sets the range and interval from the data. Anomalies use contrasting colors on either side of zero. You can change the palette and levels or let the scale follow the selected region.
- **Compute a field with one command.** Display a climatology, take a gradient, integrate a layer or apply a filter. For wind, calculate convergence, divergence or curl. ql reuses loaded grids and runs large jobs in parallel when resources permit.

### How ql compares

ql bridges the gap between a file viewer and a general-purpose analysis system. One command installs it on each machine. You can then check a derived field without writing a script.

| Task | When to use ql | When another tool is a better fit |
|---|---|---|
| Browse a time sequence | Step through a remote dataset over SSH and switch from a map to a filtered section. | [Ncview](https://manpages.debian.org/unstable/ncview/ncview.1.en.html) is a simple choice for looping through netCDF slices in X11. It caches frames for replay. |
| Make a map | Start with automatic colors, contour intervals and units, then adjust them in the plot window. | [Panoply](https://www.giss.nasa.gov/tools/panoply/) offers over 200 projections compared with nine in ql, plus THREDDS and OPeNDAP catalog browsing. |
| Calculate a field | Switch between a field, its climatology and its anomalies in the same window. | [GrADS](https://github.com/j-m-adams/GrADS) offers more flexibility for custom formulas, nested expressions and scripted analyses. |

## Install

Run this line in a terminal on macOS or Linux. **For SSH, install ql on your laptop and on each data server.**

```sh
curl -fsSL https://github.com/sugtog/viloka/releases/download/v0.2.2/get.sh | sh
```

The installer selects the build for your machine, installs `~/.local/bin/ql` and adds the directory to your shell's search path. No administrator privileges are needed. **Open a new terminal or reconnect over SSH** to use `ql`.

## Quick start over SSH

Replace `lab` with your SSH host or alias and the example paths with files on that server.

### Open a file from your laptop

Run this command on your laptop to open a remote file in a local window. No display service is needed.

```sh
ql lab:/data/era5/q.nc
```

### Work from a server shell

If you usually log in first, set up automatic display **on your laptop** once per server. This starts a local display service and adds a host-specific entry to `~/.ssh/config`.

```sh
ql setup lab
ssh lab
```

**On the server**, open the fields you want to explore. This example uses specific humidity (`q`) and the eastward and northward wind components (`u`, `v`).

```sh
cd /data/era5
ql q.nc u.nc v.nc
```

### Explore the map

Keep the SSH connection open. Type commands in the plot window or at the server's `ql>` prompt and press **Enter**.

1. Select `q` in the window, then type `wind u v` to overlay wind vectors.
2. Type `lev 850` to select 850 hPa. Press **→** to step forward in time.
3. Drag over a region to zoom in. Use `save map.png` to save the result on your laptop.
4. Press **q** on an empty line to return to the server shell.

### SSH options

- **Files and output.** `add` browses the server from the directory where you started ql. `!pwd` and other shell commands run on the server. `save destination` switches the output location between laptop and server.
- **Already logged in.** If ql is waiting for a display, leave it running. In another terminal on your laptop, run `ql attach lab` or `ql attach lab ID` using the displayed session ID.
- **Jump hosts.** Use the final server's alias with `ProxyJump`. Only the two endpoints need ql. Automatic display requires OpenSSH support for `Match sessiontype` and Unix socket forwarding. If unavailable, open the file directly from your laptop.
- **Manage setup.** Run `ql setup lab --remove` on the laptop to remove the entry. Add `--dry-run` to either setup command to preview changes.

## Data sources

ql reads netCDF, GRIB1/2 and GrADS files (`.ctl` with binary data). Longitude and latitude coordinates must be one-dimensional.

| Source | Run in the shell |
|---|---|
| Local files | `ql t.nc` or `ql 'era5_{q,u,v}_*.nc'` |
| Dataset registered in `~/.config/ql/data.toml` | `ql -d era5` to choose fields, or `ql -d q,u,v era5` |
| Public ERA5 on Google Cloud | `ql -g era5` for the latest 24 finalized hours, or `ql -g era5 t 2022-12-31T00:00Z..2023-01-01T00:00Z` |
| Dataset or cloud access through a server | `ql lab: -d q,u,v era5` or `ql lab: -g era5 t 2022-12-31T00:00Z` |

For public ERA5, use `final` for the finalized record or `all` to include provisional data. You can also name fields with `--vars` (or `--var`, `--field`) and specify `--time TIME` or `--range START END`. Run `ql --help` (`ql -h`, `ql help`) for launch options or `ql --version` for the installed version.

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
| Average or integrate | `mean lat 5S..5N`, `mean time #1..#8`, `integral lev 1000..500`. Pressure-level means use layer thickness as weights. For specific humidity, ql integrates with pressure in Pa and divides by gravity to give water mass per unit area in kg m⁻². Use `unit mm` for equivalent water depth. |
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

Run `ql update` on your laptop and on each server. Use `ql update --dry-run` to preview the update.

To uninstall, first remove each automatic display entry with `ql setup lab --remove` on the laptop. Extract a [release archive](https://github.com/sugtog/viloka/releases/tag/v0.2.2) and run `./install.sh --uninstall` in the extracted directory.

[Data and asset credits](NOTICE.md)

# 日本語

[English](#ql)

**ql** は、気象・気候の格子データを扱う軽量・高速なクイックルックツールです。macOS と Linux で動作し、モダンな GUI と Unix でおなじみのコマンドやキーボードショートカットを併用できます。

**SSH 経由での利用を前提に設計しています。** サーバー側で netCDF、GRIB、GrADS の格子データを読み込んで計算し、図を手元の PC に表示します。データのダウンロードも X11 転送の設定も不要です。手元のファイルも開けます。

研究で使う量をその場で計算し、元の変数と同じように手軽に確認できます。たとえば、比湿のデータを開いて `integral lev 1000..500` と入力すると、1000～500 hPa の層に含まれる水蒸気量（kg m⁻²）の分布を地図で確認できます。中間ファイルを作る必要はありません。

[インストール](#インストール) · [SSH で使う](#ssh-で使う) · [地図と断面図](#地図と断面図) · [解析](#解析) · [コマンドとショートカット](#コマンドとショートカット)

![SSH 経由で ERA5 を開き、比湿に風ベクトルを重ね、比湿の鉛直積分と気候値からの偏差を表示する。断面図にフィルターをかけ、時系列を調べる](assets/demo/ja.gif)

## 主な機能

- **GUI とコマンドラインを併用**　現在の図で使える作図・解析コマンドは、図のウィンドウでも端末の `ql>` プロンプトでもすべて実行できます。たとえば、気候値からの偏差を表示するには、「解析」メニューで「偏差」をクリックするか、**Ctrl+A** を押すか、`anomaly` と入力します。
- **任意の 2 軸で作図**　経度・緯度・時間・鉛直のうち、データに含まれる任意の 2 軸を選べます。地図をドラッグして拡大したり、時間高度断面図で鉛直分布の変化を見たり、緯度帯で平均した経度時間断面図で変動が東西に伝わる様子を追ったりできます。
- **配色を自動調整**　変数に応じてカラーマップを選び、データから色の範囲と階級幅を決めます。偏差は 0 を中心に、正負を対照的な色で示します。配色や階級を手動で変更したり、表示領域に合わせて色の範囲を自動調整したりできます。
- **コマンド 1 つで解析**　気候値の表示、勾配の計算、鉛直積分、フィルター処理のほか、水平風の収束・発散や回転も求められます。読み込み済みの格子値を再利用し、計算資源に余裕があれば負荷の大きな処理を並列化します。

### ほかのツールとの使い分け

ql は、データビューアと汎用解析ツールの中間に位置します。各端末やサーバーにコマンド 1 つでインストールでき、スクリプトを書かずに、研究に必要な量をその場で計算して確認できます。

| 作業 | ql が向いている場合 | ほかのツールが向いている場合 |
|---|---|---|
| 時間変化を追う | SSH 接続先のデータを時刻順に見ながら、地図からフィルターをかけた断面図に切り替えたいとき。 | X11 で netCDF の断面を繰り返し再生するには [Ncview](https://manpages.debian.org/unstable/ncview/ncview.1.en.html) が手軽です。表示したコマをキャッシュして再生に使います。 |
| 地図を描く | 配色、等値線間隔、単位を自動で決め、図を見ながら調整したいとき。 | [Panoply](https://www.giss.nasa.gov/tools/panoply/) は 200 種類を超える投影法に対応し（ql は 9 種類）、THREDDS や OPeNDAP のカタログも閲覧できます。 |
| データを解析する | 同じウィンドウで元の場、気候値、偏差を切り替えて見比べたいとき。 | 独自の計算式を使ったり、式を入れ子にしたり、解析をスクリプトで自動化したりするには [GrADS](https://github.com/j-m-adams/GrADS) が適しています。 |

## インストール

macOS または Linux の端末で次の 1 行を実行します。**SSH で使う場合は、手元の PC とデータのある各サーバーにそれぞれインストールしてください。**

```sh
curl -fsSL https://github.com/sugtog/viloka/releases/download/v0.2.2/get.sh | sh
```

インストーラーが環境に合う実行ファイルを選び、`~/.local/bin/ql` にインストールして、シェルの検索パスにそのディレクトリを追加します。管理者権限は不要です。**新しい端末を開くか、SSH でログインし直すと**、`ql` を実行できます。

## SSH で使う

以下の例では、`lab` を普段使っている SSH のホスト名または別名に、ファイルのパスをサーバー上の実際のパスに置き換えてください。

### 手元の PC から直接開く

手元の PC で次の 1 行を実行すると、サーバー上のファイルを手元のウィンドウで開けます。表示用サービスの設定は不要です。

```sh
ql lab:/data/era5/q.nc
```

### サーバーにログインしてから開く

普段から SSH でログインして作業する場合は、**手元の PC** で接続先ごとに一度だけ自動表示を設定します。手元の PC で表示用サービスが起動し、`~/.ssh/config` に接続先の設定が追加されます。

```sh
ql setup lab
ssh lab
```

**サーバー側** で、調べたい変数のファイルを開きます。ここでは比湿（`q`）、東西風（`u`）、南北風（`v`）を使います。

```sh
cd /data/era5
ql q.nc u.nc v.nc
```

### 地図を操作する

操作中は SSH 接続を維持してください。コマンドは図のウィンドウかサーバーの `ql>` プロンプトに入力し、**Enter** で実行します。

1. ウィンドウで `q` を選び、`wind u v` で比湿の分布に風ベクトルを重ねます。
2. `lev 850` で 850 hPa 面に切り替え、**→** で時刻を 1 コマ進めます。
3. 見たい範囲をドラッグして拡大します。`save map.png` で図を手元の PC に保存します。
4. 入力欄が空のときに **q** を押すと、サーバーのシェルに戻ります。

### SSH 接続時の設定と操作

- **ファイルの選択と保存先**　`add` では、サーバーで ql を起動したディレクトリを起点にファイルを選べます。`!pwd` などのシェルコマンドはサーバー側で実行されます。`save destination` で保存先を手元の PC とサーバーの間で切り替えます。
- **ログイン済みのサーバーで ql が接続待ちになった場合**　ql を終了せず、手元の PC で別の端末を開き、`ql attach lab` を実行します。セッションを指定する場合は、表示された ID を使って `ql attach lab ID` を実行します。
- **踏み台を経由する場合**　`ProxyJump` を設定した最終接続先の別名を使います。ql が必要なのは手元の PC と最終接続先だけです。自動表示には、`Match sessiontype` に対応した OpenSSH と Unix ソケット転送の許可が必要です。利用できない場合は、手元の PC から直接開いてください。
- **設定の解除と確認**　手元の PC で `ql setup lab --remove` を実行すると、接続先の設定を解除できます。登録・解除のどちらも、`--dry-run` を付けると変更内容だけを確認できます。

## データの種類と開き方

netCDF、GRIB1/2、GrADS（`.ctl` とバイナリデータ）に対応しています。経度と緯度の座標がそれぞれ 1 次元の格子を扱います。

| データ | 端末で実行するコマンド |
|---|---|
| 手元のファイル | `ql t.nc` または `ql 'era5_{q,u,v}_*.nc'` |
| `~/.config/ql/data.toml` に登録したデータセット | `ql -d era5` で変数を選択。変数を指定して開くには `ql -d q,u,v era5` |
| Google Cloud で公開されている ERA5 | `ql -g era5` で確定値の直近 24 時間分を表示。期間を指定するには `ql -g era5 t 2022-12-31T00:00Z..2023-01-01T00:00Z` |
| サーバー経由で開く登録データやクラウドデータ | `ql lab: -d q,u,v era5` または `ql lab: -g era5 t 2022-12-31T00:00Z` |

公開 ERA5 の確定値を全期間にわたって開くには `final`、暫定値も含めるには `all` を指定します。変数は `--vars`（または `--var`、`--field`）、時刻は `--time TIME`、期間は `--range START END` でも指定できます。起動オプションは `ql --help`（`ql -h`、`ql help`）、インストール済みのバージョンは `ql --version` で確認できます。

## 地図と断面図

`axes X Y` で横軸と縦軸を指定します。たとえば、`axes lat lev 135E #1` と入力すると、最初の時刻について、東経 135°に沿った南北断面図が描けます。

表示する 2 軸とデータにない軸を除き、残りの座標を **`lon`、`lat`、`time`、`lev` の順**に指定します。値を 1 つ指定するとその座標に固定し、範囲を指定するとその区間で平均します。鉛直軸のないファイルで経度時間断面図を描く場合は、下の例の末尾の `850` を省きます。

| 図の種類 | 気圧面データでの指定例 |
|---|---|
| 地図（経度 × 緯度） | `axes lon lat #1 850` で最初の時刻の 850 hPa 面を表示 |
| 東西断面図（経度 × 気圧） | `axes lon lev 5S..5N #1` で最初の時刻について南緯 5°～北緯 5°を平均 |
| 南北断面図（緯度 × 気圧） | `axes lat lev 135E #1` で最初の時刻について東経 135°に沿う断面を表示 |
| 時間高度断面図（時間 × 気圧） | `axes time lev 135E 35N` で東経 135°、北緯 35°の鉛直分布の時間変化を表示 |
| 経度時間断面図（経度 × 時間） | `axes lon time 5S..5N 850` で 850 hPa 面の南緯 5°～北緯 5°の平均を表示 |
| 時間緯度断面図（時間 × 緯度） | `axes time lat 120E..150E 850` で 850 hPa 面の東経 120°～150°の平均を表示 |

`transpose` で縦横の軸を入れ替え、`log` で鉛直軸の対数表示を切り替え、`reverse` で時間軸の向きを反転します。`axes map` で直前の地図に戻ります。

### 経度時間断面図にフィルターをかける

操作例のホフメラー図を描くには、850 hPa 面の比湿の日平均データを 2017 年 3 月 7 日から 2018 年 12 月 25 日まで開きます。次のコマンドで南緯 5°～北緯 5°の平均を求め、20～100 日周期の変動を抽出します。

時間軸のある図で `time` を使うと、表示期間を 2018 年 1～2 月に絞りながら、前後各 300 日分のデータをフィルター処理に使えます。

```text
lon 30 210; axes lon time 5S..5N 850
time 2018-01 2018-02
filter time lanczos bandpass 20d 100d
save hov.png
```

## 解析

コマンドを入力して **Enter** を押すか、`analysis` で解析メニューを開いて操作を選びます。以下の例はそれぞれ独立しています。平均・積分・微分を解除するには `analysis off` を使います。

| 操作 | コマンド例 |
|---|---|
| 気候値と偏差 | `clim` で気候値の表示を切り替え、`anomaly` で元の値から気候値を引いた偏差を表示します。`baseline 1991 2020` は基準期間を既定の 1991～2020 年に設定します。各格子点で少なくとも 2 年分の有効な値が必要です。`smooth` で日別気候値の平滑化を切り替え、`save-clim` でこれらの設定を保存します。 |
| 平均と積分 | `mean lat 5S..5N` は緯度方向の平均、`mean time #1..#8` は時間平均、`integral lev 1000..500` は 1000～500 hPa の鉛直積分です。気圧面データの鉛直平均は各層の気圧差で重み付けします。比湿の鉛直積分では、気圧を Pa に換算して積分し、重力加速度で割って単位面積当たりの水蒸気量（kg m⁻²）を求めます。`unit mm` で水の深さ（mm）に換算できます。 |
| 勾配 | `gradient lon` と `gradient lat` で東西方向と南北方向の微分を求めます。水平距離の単位は m です。`gradient mag` は水平勾配の大きさ、`gradient lev` は鉛直微分、`gradient time` は時間微分です。 |
| 風の解析 | `convergence u v` で水平風の収束、`divergence u v` で発散、`curl u v` で回転の鉛直成分（相対渦度）を求めます。 |
| リサンプリング | `resample 1d mean` は日平均、`resample 1mo sum` は月ごとの合計を求めます。`resample mean` と `resample sum` では集計間隔を入力できます。解除は `resample off` です。降水強度などの単位時間当たりの量を積算するには、`integral time #1..#24` のように時間積分します。 |
| フィルター | `filter time lanczos bandpass 20d 100d` で 20～100 日周期の変動を抽出し、`filter space lon butterworth lowpass 1000km` で経度方向にローパスフィルターをかけます。`lowpass`、`highpass`、`bandpass` を時間（`time`）、水平 2 方向（`space`）、経度方向（`space lon`）、緯度方向（`space lat`）に適用できます。`filter off time` で時間フィルターを、`filter off` ですべてのフィルターを解除します。 |

## コマンドとショートカット

入力欄が空のときに **Enter** を押すか、図を右クリックすると操作メニュー（`menu`）が開きます。`help` で現在の図に使える操作を確認できます。`view`、`map`、`plot`、`sections`、`analysis`、`prefs` で各メニューを直接開けます。表示言語は `language en` で英語、`language ja` で日本語に切り替えます。

### キーボードショートカット

入力欄が空のときに使えます。

| キー | 操作 | キー | 操作 |
|---|---|---|---|
| **Ctrl+O** / **+** | 変数の選択（`vars`）/ 重ね描き（`layers`） | **Ctrl+S** | 図を保存（`save`） |
| **Ctrl+T** / **Ctrl+E** | 時刻（`time`）/ 高度・気圧面（`lev`） | **Ctrl+G** | 地図投影（`proj`） |
| **Ctrl+X** / **Ctrl+Y** | 軸の選択（`axes`）/ 時系列（`ts`） | **Ctrl+W** | 表示範囲をリセット（`world`） |
| **Ctrl+Q** / **Ctrl+R** | カラーマップ（`cmap`）/ 色の範囲（`range`） | **Ctrl+U** | 単位の換算（`unit`） |
| **Ctrl+C** / **Ctrl+A** | 気候値（`clim`）/ 偏差（`anomaly`） | **Space** | 再生・停止（`play`） |
| **Ctrl+B** / **Ctrl+F** | 前の図に戻る / 次の図に進む（`back`、`forward`） | **c** | 起動時の図に戻る |
| **← →** / **↑ ↓** | 時刻 / 高度を変更。表示軸の場合は参照線を移動 | **q** / **Ctrl+D** | 終了 |

**処理中に Ctrl+C を押すと、処理が中断されます。** 気候値の表示を切り替えられるのは、処理が終わり、入力欄が空のときです。起動時のファイル読み込みは **Esc** または **q** でも中止できます。

### マウスとウィンドウの操作

- **ドラッグ** で表示範囲を拡大できます。**ポインターを合わせる** と、その地点の値が表示されます。**クリック** で位置を固定し、矢印キーで格子点を移動して **Enter** を押すと、その地点の時系列が開きます。**Shift+クリック** でも直接開けます。矢印キーは長押しで連続移動、**Esc** は選択の取り消しや参照線の解除に使います。
- 時刻、高度・気圧面、カラーバーはクリックして変更できます。スクロールで時刻を進めたり戻したりできます。高度・気圧面のラベル上でスクロールすると層が切り替わります。スライダーで選んだ時刻は **Enter** で確定し、層はドラッグを終えると切り替わります。
- 全画面表示でないときは **Cmd** または **Ctrl** と **+**、**=**、**−** のいずれかを同時に押すとウィンドウを拡大・縮小できます。macOS では **Ctrl+クリック** でも操作メニューが開きます。ウィンドウを閉じるには **Cmd+W** または **Cmd+Q**（Linux では **Super+W** または **Super+Q**）を使います。

### コマンド一覧

<details>
<summary>座標の指定、再生、時系列</summary>

| 操作 | コマンド |
|---|---|
| 座標を選ぶ | `lev 850`（`plev` も同じ）、`time latest`、`time #-1` のように指定します。番号の始まりは `index 0` または `index 1`（既定）で設定します。負の番号は末尾から数えます。 |
| 端点を指定する | `first` / `last`、`min` / `max`、`earliest` / `latest`、`westernmost` / `easternmost`、`southernmost` / `northernmost`、`bottom` / `top` が使えます。経度や緯度が表示軸のときは範囲を指定します。断面の位置を固定する場合は値を 1 つ指定します。 |
| 範囲を指定する | 区切りには `..`、`:`、`~` を使い、始点や終点を省略できます。例は `time #100:`、`time :#500`、`lon all`（全経度）です。`time 2018-01` はその月の最初の時刻、`time 2010 2020` はデータのある 2010 年の最初の時刻から 2020 年の最後の時刻までを指定します。 |
| 表示範囲を変える | `lon 120 150; lat 25 55` または `region 120 150 25 55` で領域を指定します。`fit` で地図の範囲を格子の外端に合わせ、`zoom` で断面図や時系列の範囲を指定します。`world` で全範囲に戻します。 |
| 期間を絞る | `time` で期間を指定すると、時間軸のある図では表示期間が、地図では再生期間が変わります。`time all` で元に戻ります。`period` は時間軸のある図でも処理対象の期間を変更し、`period all` で全期間に戻します。 |
| 再生する | `playback #1 #8 5fps` で再生区間と速度を指定します。公開 ERA5 の先読みに対応した地図（フィルターなしの正距円筒図法、PlateCarree）では、`buffer 60` で先の時刻を、`buffer -60` で前の時刻を最大 60 コマ読み込みます。指定できる上限は 240 コマです。 |
| 格子値と時系列を調べる | `inspect` で座標を指定して値を調べます。`ts here` は直前に調べた地点の時系列を表示します。`ts point` ではクリックで地点を選び、`ts area` ではドラッグで平均する領域を選びます。選択中に **Enter** で座標入力に切り替え、右クリックで取り消せます。`ts coords`（別名 `coords`）でも座標を入力できます。直接指定する例は `ts 135E 35N 850` と `ts 120E..150E 5S..5N 850` です。 |

</details>

<details>
<summary>変数、重ね描き、地図、配色</summary>

| 操作 | コマンド |
|---|---|
| データを選ぶ | `datasets` で登録済みのデータセットを一覧表示します。ファイルを開いている場合は `add` で追加のファイルを選べます。`details` でメタデータを確認できます。`vars q` は比湿、`vars u v` は風ベクトル、`vars q u v` は両方を表示します。 |
| 変数を重ねる | `main q` で主変数を比湿に変更し、`overlay u` で東西風の等値線、`wind u v` で風ベクトルを重ねます。`overlay off` と `wind off` でそれぞれ非表示にします。水平格子が異なるときは、`layers` で主変数の格子に補間するかどうかを選べます。 |
| 描画方法を選ぶ | `style contourf` は等値線による塗り分け、`style pcolormesh` は格子ごとの塗り分け、`style contour` は等値線です。等値線の表示中に `contour 0.7 blue off` で線幅、色、ラベルの有無を指定します。ラベル欄のクリックまたは **← →** でも表示を切り替えられます。 |
| 風ベクトルを描く | 風ベクトルの表示中に `vector 25 1.5 blue` で矢印の間隔、長さ、色を指定します。東西断面では `wind u w`、南北断面では `wind v w` を使います。ここで `w` は鉛直速度です。`vector vertical 2` で鉛直成分を 2 倍に拡大して描きます。 |
| 地図を設定する | `proj` で 9 種類の地図投影法から選べます。たとえば `proj robinson` はロビンソン図法です。`center` で投影の中心などを指定します。陸地マスクは `land on`、`land off` で表示を切り替え、`land #333333` で色を指定します。 |
| グリッド線を設定する | どの図でも `grid on 1 blue off` でグリッド線の有無、線幅、色、目盛ラベルの有無を指定できます。線とラベルは各項目をクリックして表示を切り替えられます。`grid default` で既定値を編集し、`grid save` で現在の設定を既定値として保存します。 |
| 配色を選ぶ | `cmap viridis` で配色を指定し、`cmap reverse` で反転、`cmap auto` で自動選択に戻します。一覧ではポインターを合わせるか **↑ ↓** でプレビューし、**Space** または反転ボタンで色の順序を反転します。クリックまたは **Enter** で確定します。`palette` で変数と表示量の組み合わせごとに配色を保存します。 |
| 色の範囲を決める | `range -3.5 3.5 0.5` で下限、上限、階級幅を指定します。`scale` で手動設定の入力欄が開きます。範囲の途中に 0 の境界がある場合は、両側を白い 1 階級にまとめます。`range auto` で自動設定に戻ります。`range region` は表示領域を基準にし、`range exact` は全時刻を調べます。`range levels` で全層共通の配色範囲に切り替えられます。`autorange on` と `autorange off` で表示領域に応じた自動調整を切り替えます。 |
| 単位を換算する | `unit C`、`unit native`、`unit auto` で摂氏、ファイルの単位、自動換算を選べます。エネルギー量とフラックスの換算に使う時間幅は `unit interval` で指定します。`math 2 -1` で単位換算後の値 x を 2x − 1 に変換して表示し、`math reset` で変換を解除します。 |

</details>

<details>
<summary>コマンド入力、メニュー、文字の編集</summary>

- コマンドは **Enter**（端末では **Ctrl+M** も可）で実行します。複数のコマンドは `;` または `|` でつなぎます。入力フォームを開くコマンドは最後に置いてください。先頭に `!` を付けると、後続の文字列をシェルで実行します。ウィンドウ内の出力はホイール、**↑ ↓**、**Page Up/Down**、**Home/End** でスクロールでき、**Esc** で閉じます。
- **Tab** と **Shift+Tab** で補完候補を順に選びます。**Ctrl+P** と **Ctrl+N** で入力履歴や候補をたどれます。入力中は **↑ ↓** も使えます。**Esc** または **Ctrl+C** で入力を取り消します。
- メニューは文字を入力して絞り込むか、スクロールして探します。時刻や高度の一覧では値または `#index` を入力し、**Enter** を押します。項目間の移動は **↑ ↓**、**Tab**、**Shift+Tab**、**Ctrl+P/N**、選択は **Enter** またはクリックです。表示されたショートカットや `:N` でも選べます。検索欄が空なら **←** で前の画面に戻り、**→** で項目を選べます。**Esc** で検索を解除するか、前の画面に戻ります。右クリックでも戻れます。選択が必須でないパネルは枠外のクリックで閉じられます。**Ctrl+C** でメニューを閉じます。
- `add` では **↑ ↓** でパスを選び、**Tab** で補完し、**Enter** またはクリックで開きます。`details` では変数のタブをクリックするか、**Tab**、**Shift+Tab** で切り替えます。検索欄が空なら **← →** も使えます。大量のデータを読み込む際は、**↓** で実行する項目を選び、**Enter** で確定します。
- 文字の編集中は **← →** または **Ctrl+B/F** でカーソルを動かし、**Home/End** または **Ctrl+A/E** で先頭・末尾に移動します。**Backspace** で左の文字、**Delete** または **Ctrl+D** で右の文字を削除します。コマンド入力中は **Ctrl+W** で直前の単語を削除します。**Ctrl+U** はカーソルから先頭まで（フォームでは欄全体）、**Ctrl+Q** は末尾までを削除します。ウィンドウへの貼り付けは Mac では **Cmd+V**、Linux では **Ctrl+V**、または **Shift+Insert** です。

</details>

<details>
<summary>図の保存、表示の再現、環境設定</summary>

- **図を保存する**　静止画は `save map.png` または `save section.pdf` で保存します。動画は FFmpeg を使い、`save h264 wind.mp4`、`save h265 wind.mp4`、`save wind.gif` で保存します。`save png`、`save pdf`、`save gif` で保存用の入力フォームが開きます。`batch time #1 #8 png` は時刻ごとに画像を保存します。`batch` では層の範囲、PDF 形式、出力ディレクトリも指定できます。
- **保存の既定値を設定する**　`save theme dark` または `save theme light` で保存図の背景を変更します。次回以降の背景は `save default theme light` または `save default theme dark`、保存先は `save default destination local` または `save default destination remote` で指定します。`defaults` で図の幅、解像度、動画のサイズ、フレームレートを設定します。動画形式は `codec h264`、`codec h265`、`codec gif` から選びます。
- **図の設定を呼び出す**　`views` で図の設定に名前を付けて保存し、後から開けます。`prefs` ではテーマ（`theme system`、`theme light`、`theme dark`）、表示言語、番号の開始値などを設定できます。
- **データを管理する**　`stats` で統計を再計算し、`prepare` で全層の色の範囲をあらかじめ求めます。クラウドデータのディスクキャッシュの上限は `cache 512m`、`cache 1g`、`cache 2g`、`cache 5g`、`cache 10g` で設定します。`cache off` でキャッシュを無効にします。

</details>

## 更新とアンインストール

手元の PC と各サーバーで、それぞれ `ql update` を実行します。更新内容だけを確認するには `ql update --dry-run` を使います。

アンインストールするには、まず手元の PC で接続先ごとに `ql setup lab --remove` を実行し、自動表示の設定を解除します。[リリースページ](https://github.com/sugtog/viloka/releases/tag/v0.2.2)からアーカイブをダウンロードして展開し、展開先のディレクトリで `./install.sh --uninstall` を実行します。

[データと素材の出典](NOTICE.md)
