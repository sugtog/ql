//! 端末から操作していると図は非アクティブのままになる。処理中だけ
//! App Nap の対象外とし、画面やシステムのアイドルスリープは妨げない。
use objc2::{
    rc::Retained,
    runtime::{NSObjectProtocol, ProtocolObject},
};
use objc2_foundation::{NSActivityOptions, NSProcessInfo, ns_string};

pub(crate) struct Activity {
    token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    playback: bool,
}

fn options(playback: bool) -> NSActivityOptions {
    let mut flags = NSActivityOptions::UserInitiatedAllowingIdleSystemSleep;
    if playback {
        // 非表示の窓では約30秒後にタイマーがまとめられ、コマ間隔が乱れる。
        // 時刻再生中だけ精度を要求し、停止時には通常の待機に戻す。
        flags |= NSActivityOptions::LatencyCritical;
    }
    flags
}

impl Activity {
    pub(crate) fn update(active: &mut Option<Self>, reply: &super::Response) {
        let playback = reply.active.then_some(reply.playback);
        if playback != active.as_ref().map(|a| a.playback) {
            *active = playback.map(Self::begin);
        }
    }

    fn begin(playback: bool) -> Self {
        Self {
            token: NSProcessInfo::processInfo().beginActivityWithOptions_reason(
                options(playback),
                ns_string!("Drawing or playing a weather field"),
            ),
            playback,
        }
    }
}

impl Drop for Activity {
    fn drop(&mut self) {
        // SAFETY: beginActivity から受け取ったトークンを生成元に一度だけ返す。
        unsafe { NSProcessInfo::processInfo().endActivity(&self.token) }
    }
}

#[test]
fn precision_only_during_playback_and_idle_sleep_always_allowed() {
    use NSActivityOptions as Opt;
    for playback in [false, true] {
        let flags = options(playback);
        assert_eq!(flags.contains(Opt::LatencyCritical), playback);
        assert!(!flags.intersects(Opt::IdleSystemSleepDisabled | Opt::IdleDisplaySleepDisabled));
    }
}
