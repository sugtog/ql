//! キー、コマンド名、値を含む入力例を混在させない。見出しはスクロール中も残る。
use super::{Axis, Control, Menu, Operation, commands, panel::Panel, tr};
use crate::{render::labels::number, view::Mode};

impl Control {
    pub(super) fn help(&self) -> Panel {
        let en = self.english();
        let s = |ja: &str, english: &str| tr(en, ja, english);
        let v = &self.view;
        let m = self.m();
        let base = self.config.index_base;
        let time = !m.times.is_empty();
        let level = !m.levels.is_empty();
        let play = !v.varies(Axis::Time) && commands::positions(v, m, Axis::Time) > 1;
        let series = !v.series && m.nt() > 1;
        let color = !v.series && v.mode != Mode::Wind;
        let fill = color && v.mode != Mode::Lines;
        let mut p = Panel::list(
            Menu::Help,
            &s("使い方とキー操作", "Help & shortcuts"),
            vec![],
        );
        p.hint = s("↑ ↓ で移動   Esc で戻る", "↑ ↓ to browse · Esc to go back");
        let mut add = |group: &str, ja: &str, english: &str, action: &str| {
            p.add(group, s(ja, english), action, Operation::Back)
        };
        let key = s(
            "ショートカットキー（入力欄が空のとき）",
            "Shortcut keys · empty command line",
        );
        add(&key, "操作メニューを開く", "Open actions", "Enter");
        add(&key, "変数を選ぶ", "Choose a variable", "Ctrl+O");
        if !v.series {
            add(&key, "重ね描きを開く", "Edit layers", "+");
        }
        if time {
            add(&key, "時刻の一覧を開く", "Choose a time", "Ctrl+T");
            if v.varies(Axis::Time) {
                add(&key, "時刻の参照線を移動", "Move the time cursor", "← / →");
            } else {
                add(&key, "前の時刻 / 次の時刻", "Previous / next time", "← / →");
            }
        }
        if level {
            add(&key, "高度・気圧面を選ぶ", "Choose a level", "Ctrl+E");
            if v.varies(Axis::Z) {
                add(&key, "高度の参照線を移動", "Move the level cursor", "↑ / ↓");
            } else {
                add(&key, "上の層 / 下の層", "Level up / down", "↑ / ↓");
            }
        }
        if v.map() {
            add(&key, "地図投影を選ぶ", "Choose a projection", "Ctrl+G");
        }
        add(&key, "起動時の図に戻る", "Return to the initial plot", "c");
        add(&key, "全範囲に戻す", "Reset zoom", "Ctrl+W");
        if fill {
            add(&key, "カラーマップを選ぶ", "Choose a colormap", "Ctrl+Q");
        }
        if color {
            add(&key, "色の範囲と間隔", "Color range and step", "Ctrl+R");
        }
        add(&key, "単位を変換", "Convert units", "Ctrl+U");
        add(&key, "断面図", "Sections", "Ctrl+X");
        if series || v.series {
            add(&key, "時系列", "Time series", "Ctrl+Y");
        }
        if time {
            add(&key, "気候値の表示・解除", "Toggle climatology", "Ctrl+C");
            add(&key, "偏差の表示・解除", "Toggle anomaly", "Ctrl+A");
        }
        if play {
            add(&key, "再生・停止", "Play / pause", "Space");
        }
        add(
            &key,
            "前の表示 / 次の表示",
            "Previous / next view",
            "Ctrl+B / Ctrl+F",
        );
        add(&key, "図を保存", "Export", "Ctrl+S");
        add(&key, "終了", "Quit", "q");
        let input = s("キー操作（入力・選択中）", "Keys · typing or selecting");
        add(&input, "コマンドを実行", "Run a typed command", "Enter");
        add(&input, "選択を確定", "Confirm selection", "Enter");
        add(&input, "入力を取り消す / 戻る", "Cancel / go back", "Esc");
        add(
            &input,
            "補完候補を進む / 戻る",
            "Next / previous match",
            "Tab / Shift+Tab",
        );
        add(
            &input,
            "古い入力 / 新しい入力",
            "Older / newer input",
            "Ctrl+P / Ctrl+N",
        );
        add(
            &input,
            "処理中の計算を中止",
            "Cancel a running job",
            "Ctrl+C",
        );
        let mouse = s("図のウィンドウでの操作", "In the plot window");
        add(
            &mouse,
            "操作メニューを開く",
            "Open actions",
            &s("右クリック", "Right-click"),
        );
        add(
            &mouse,
            "範囲を拡大",
            "Zoom to selection",
            &s("ドラッグ", "Drag"),
        );
        add(
            &mouse,
            "地点の値を調べる",
            "Inspect a point",
            &s("クリック", "Click"),
        );
        if series {
            add(
                &mouse,
                "その地点の時系列",
                "Time series at point",
                &s("Shift + クリック", "Shift + click"),
            );
            add(
                &mouse,
                "選択した地点の時系列",
                "Series at selected point",
                &s("クリック後に Enter", "Click, then Enter"),
            );
        }
        add(
            &mouse,
            "ウィンドウの拡大 / 縮小",
            "Resize window",
            if cfg!(target_os = "macos") {
                "Cmd + / Cmd −"
            } else {
                "Ctrl + / Ctrl −"
            },
        );

        let cmd = s(
            "コマンド（入力して Enter）",
            "Commands · type and press Enter",
        );
        add(&cmd, "変数を選ぶ", "Choose a variable", "vars");
        if !v.series {
            add(&cmd, "重ね描きを開く", "Edit layers", "layers");
            add(&cmd, "主変数だけを変更", "Change main variable", "main");
            if v.mode != Mode::Lines && self.has_overlay() {
                add(&cmd, "等値線を重ねる", "Add contours", "overlay");
                if v.overlay.is_some() {
                    add(&cmd, "重ねた等値線を消す", "Remove contours", "overlay off");
                }
            }
            if !self.wind_options().is_empty() {
                add(&cmd, "風を重ねる", "Add wind", "wind");
                if v.wind.is_some() && v.mode != Mode::Wind {
                    add(&cmd, "重ねた風を消す", "Remove wind", "wind off");
                }
            }
        }
        if v.map() {
            add(&cmd, "地図投影を選ぶ", "Choose projection", "proj");
        } else {
            add(&cmd, "表示範囲を指定", "Set visible range", "zoom");
        }
        add(&cmd, "全範囲に戻す", "Reset zoom", "world");
        add(&cmd, "単位を選ぶ", "Choose units", "unit");
        add(
            &cmd,
            "既定の単位に戻す",
            "Restore default units",
            "unit auto",
        );
        add(
            &cmd,
            "定数倍と加算を解除",
            "Reset scale and offset",
            "math reset",
        );
        add(&cmd, "地点の値を調べる", "Inspect a point", "inspect");
        if v.series {
            add(
                &cmd,
                "地点・範囲を変更",
                "Change series location",
                "ts coords",
            );
        } else if series {
            add(
                &cmd,
                "領域平均の時系列を描く",
                "Select area to average",
                "ts area",
            );
        }
        add(&cmd, "断面図", "Sections", "axes");
        add(&cmd, "解析", "Analysis", "analysis");
        if self.has_analysis_axis(Menu::Mean) {
            add(&cmd, "平均", "Mean", "mean");
        }
        if self.has_analysis_axis(Menu::Integral) {
            add(&cmd, "積分", "Integral", "integral");
        }
        if self.can_resample() {
            add(&cmd, "時間のリサンプリング", "Resample time", "resample");
            if v.resample.is_some() {
                add(
                    &cmd,
                    "リサンプリングを解除",
                    "Clear resampling",
                    "resample off",
                );
            }
        }
        if self.has_analysis_axis(Menu::Gradient) {
            add(&cmd, "勾配", "Gradient", "gradient");
        }
        add(
            &cmd,
            "水平風の収束",
            "Horizontal convergence",
            "convergence",
        );
        add(&cmd, "水平風の発散", "Horizontal divergence", "divergence");
        add(&cmd, "水平風の回転", "Vertical curl", "curl");
        add(&cmd, "計算を解除", "Clear calculation", "analysis off");
        add(
            &cmd,
            "時間・空間フィルター",
            "Time / space filters",
            "filter",
        );
        if time {
            add(
                &cmd,
                "日別気候値の平滑化",
                "Smooth daily climatology",
                "smooth",
            );
            add(&cmd, "気候値の基準期間", "Reference period", "baseline");
        }
        if play {
            add(&cmd, "再生区間と速度", "Playback range & speed", "playback");
        }
        if self.can_batch() {
            add(
                &cmd,
                "静止画をまとめて保存",
                "Export multiple stills",
                "batch",
            );
        }
        add(&cmd, "図の設定を保存・読み込む", "Saved views", "views");
        add(&cmd, "データの詳細", "Data details", "details");
        add(&cmd, "アプリの設定", "Settings", "prefs");
        add(&cmd, "クラウドキャッシュ", "Cloud cache", "cache");
        add(&cmd, "画面のテーマを選ぶ", "Choose a screen theme", "theme");

        let ex = s(
            "入力例（値を変えて Enter）",
            "Examples · edit values, then press Enter",
        );
        add(
            &ex,
            "画面をライトに変更",
            "Use light screen theme",
            "theme light",
        );
        add(
            &ex,
            "表示言語を変更",
            "Change language",
            if en { "language ja" } else { "language en" },
        );
        add(
            &ex,
            "変数一覧の先頭の項目を選ぶ",
            "First row in the variable list",
            ":1",
        );
        if time {
            add(&ex, "最初の時刻", "Earliest time", "time earliest");
            add(&ex, "最後の時刻", "Latest time", "time latest");
            add(
                &ex,
                "月内の先頭の時刻",
                "First time in a month",
                "time 2020-06",
            );
            add(
                &ex,
                "番号で時刻を指定",
                "Time by index",
                &format!("time #{base}"),
            );
            add(
                &ex,
                "日時を指定",
                "Time by date",
                &format!("time {}", m.times[v.t]),
            );
        }
        if level {
            add(
                &ex,
                "高度・気圧面を指定",
                "Level by value",
                &format!("lev {}", number(m.levels[v.z])),
            );
        }
        if v.varies(Axis::Lon) {
            add(&ex, "経度の範囲を指定", "Longitude range", "lon 60 150");
            add(
                &ex,
                "西端からの範囲",
                "From westernmost longitude",
                "lon westernmost:150",
            );
        } else {
            add(
                &ex,
                "西端の経度を選ぶ",
                "Westernmost longitude",
                "lon westernmost",
            );
        }
        if v.varies(Axis::Lat) {
            add(&ex, "緯度の範囲を指定", "Latitude range", "lat -10 10");
        }
        if v.map() {
            add(
                &ex,
                "正距円筒図法を指定",
                "Plate Carrée projection",
                "proj platecarree",
            );
        }
        if matches!(self.original.inventory, crate::catalog::Inventory::Files) {
            add(&ex, "ファイルを追加", "Add a file", "add data.nc");
        }
        if !v.series {
            add(
                &ex,
                "塗りつぶし等値線で描く",
                "Use filled contours",
                "style contourf",
            );
            if fill {
                add(&ex, "カラーマップを指定", "Set colormap", "cmap viridis");
            }
            if color {
                add(
                    &ex,
                    "色の範囲と間隔を指定",
                    "Color range and step",
                    "range 0 5 1",
                );
            }
            if v.wind.is_some() {
                add(
                    &ex,
                    "矢印の間隔・長さ・色",
                    "Arrow spacing, length, color",
                    "vector 25 1.5 blue",
                );
                if v.vertical_section() {
                    add(
                        &ex,
                        "鉛直流の矢印を自動の2倍に",
                        "Double the vertical component",
                        "vector vertical 2",
                    );
                    add(
                        &cmd,
                        "鉛直流の長さを自動に戻す",
                        "Reset the vertical component",
                        "vector vertical auto",
                    );
                }
            }
            if v.mode == Mode::Lines || v.overlay.is_some() {
                add(
                    &ex,
                    "等値線の太さ・色・ラベル",
                    "Width, color, labels",
                    "contour 0.7 blue off",
                );
            }
        }
        add(
            &ex,
            "表示値を2倍して1を引く",
            "Double, then subtract 1",
            "math 2 -1",
        );
        if series {
            add(&ex, "地点の時系列", "Time series at a point", "ts 130 30");
            add(
                &ex,
                "領域平均の時系列",
                "Area mean time series",
                "ts 60 150 -10 10",
            );
        }
        if self.can_buffer() {
            add(
                &ex,
                "次の60コマを先読み",
                "Buffer next 60 frames",
                "buffer 60",
            );
            add(
                &ex,
                "前の60コマを先読み",
                "Buffer previous 60 frames",
                "buffer -60",
            );
        }
        add(&ex, "名前を付けて保存", "Save to file", "save figure.png");
        if self.can_batch() {
            let axis = if play { Axis::Time } else { Axis::Z };
            let count = commands::positions(v, m, axis).min(4);
            add(
                &ex,
                &format!("先頭から{count}枚を保存"),
                &format!("Save first {count} frames"),
                &format!("batch {} #{base} #{}", axis.name(), base + count - 1),
            );
        }
        p
    }
}
