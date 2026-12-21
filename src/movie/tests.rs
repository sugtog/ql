use super::*;

#[test]
fn gif_clock() {
    assert_eq!(gif_delays(3.).unwrap(), [33, 34]);
    assert_eq!(gif_delays(10.).unwrap(), [10, 10]);
    assert_eq!(gif_delays(1. / 0.07).unwrap(), [7, 7]);
    assert_eq!(gif_delays(1. / 0.11).unwrap(), [11, 11]);
    assert_eq!(last_delay(28, 1. / 0.155), 15);
    assert!(gif_delays(101.).is_err());
    assert!(gif_delays(0.0001).is_err());
    for fps in [3., 4., 7., 8., 10., 23.976, 29.97] {
        let ds: u32 = (1..=28).map(|n| u32::from(last_delay(n, fps))).sum();
        assert_eq!(ds, (2800. / fps).round() as u32);
    }
}

#[test]
fn landscape_and_portrait() {
    let mut f = Frame::default();
    let s = size(&f, 1920);
    assert_eq!(s.width, 1920);
    assert!(s.height < 1920);
    f.view.region = [120., 140., -50., 50.];
    let s = size(&f, 1920);
    assert_eq!(s.height, 1920);
    assert!(s.width < 1920);
}

#[test]
#[ignore = "FFmpeg (libx264, libx265, gif) and ffprobe"]
fn encode_and_cancel() -> Result<()> {
    use crate::{
        engine::Engine,
        view::{Playback, View},
    };
    let out = tempfile::tempdir()?;
    let mut engine = Engine::open(&["tests/data/temp_6h.nc".into()], false, None)?;
    let info = engine.info.clone();
    let mut frame = |t| {
        engine
            .frame(
                &View {
                    t,
                    levels: Some([260., 290., 5.]),
                    ..View::default()
                },
                &mut |_, _| Ok(()),
            )
            .map(Arc::new)
    };
    for (format, codec) in [
        (Format::H264, "h264"),
        (Format::H265, "hevc"),
        (Format::Gif, "gif"),
    ] {
        let mut save = Save {
            path: out.path().join(format!("{codec}.{}", format.suffix())),
            format,
            dpi: 300,
            inches: 8.,
            theme: ThemeMode::Light,
            movie_size: 481,
            overwrite: false,
            batch: None,
            playback: Playback {
                start: 2,
                end: 6,
                fps: 3.,
            },
        };
        let mut order = vec![];
        write(&save, &info.fields, &mut |t| {
            order.push(t);
            frame(t)
        })?;
        assert_eq!(order, [2, 3, 4, 5, 6]);
        let result = Command::new(program("ffprobe"))
            .args(["-v", "error", "-show_streams", "-of", "json"])
            .arg(&save.path)
            .output()?;
        let data: serde_json::Value = serde_json::from_slice(&result.stdout)?;
        let stream = &data["streams"][0];
        assert_eq!(stream["codec_name"], codec);
        assert_eq!(stream["nb_frames"], "5");
        assert_eq!(
            stream["width"],
            if format == Format::Gif { 481 } else { 482 }
        );
        let duration: f64 = stream["duration"].as_str().unwrap().parse()?;
        assert!((duration - 5. / 3.).abs() <= 0.005);

        let original = std::fs::read(&save.path)?;
        if format == Format::Gif {
            // 先頭にない欠測・上下限超過が後から出ても、別の階級の色に置き換えない。
            assert_ne!(original[10] & 0x80, 0);
            let n = 2usize << (original[10] & 7);
            let palette = &original[13..13 + 3 * n];
            let first = frame(2)?;
            let sc = crate::render::scale(&first, &info.fields, first.view.var)?;
            assert_eq!(sc.extend, [true, true]);
            for color in [MISSING, sc.under, sc.over] {
                assert!(palette.as_chunks::<3>().0.contains(&color), "{color:?}");
            }
        }
        assert!(write(&save, &info.fields, &mut |_| panic!()).is_err());
        save.overwrite = true;
        let err = write(&save, &info.fields, &mut |t| {
            ensure!(t == 2, "中止しました");
            frame(t)
        })
        .unwrap_err();
        assert_eq!(err.to_string(), "中止しました");
        assert_eq!(std::fs::read(&save.path)?, original);
        if format == Format::H264 {
            // 最終コマを送信した直後の中止も、既存ファイルに反映しない。
            let last = std::cell::Cell::new(false);
            let sent = std::cell::Cell::new(false);
            let err = write_checked(
                &save,
                &info.fields,
                &mut |t| {
                    last.set(t == save.playback.end);
                    frame(t)
                },
                &|| {
                    ensure!(!sent.replace(last.get()), "中止しました");
                    Ok(())
                },
            )
            .unwrap_err();
            assert_eq!(err.to_string(), "中止しました");
            assert_eq!(std::fs::read(&save.path)?, original);
        }
    }
    Ok(())
}
