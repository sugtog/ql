//! 接続前に表示する案内では、実行中の端末の言語設定を使う。
pub(super) fn localized(text: &str) -> String {
    if crate::config::Config::load().is_ok_and(|c| c.language == "en") {
        crate::i18n::translated(text)
    } else {
        text.to_owned()
    }
}

#[rustfmt::skip]
pub(crate) const MESSAGES: &[(&str, &str)] = &[
    // 導入と解除
    ("SSH の転送設定を登録・更新します。--remove で登録を解除します。", "Set up or update SSH forwarding. Use --remove to unregister a host."),
    ("--dry-run で変更内容の確認だけを行います。", "Use --dry-run to preview changes without applying them."),
    ("{} から次の設定を外します。", "Remove this block from {}"),
    ("{} で ql 用の設定を登録します。", "Add the following ql settings to {}"),
    ("{} を解除します。", "Remove {}"),
    ("{} を登録します。", "Install {}"),
    ("設定は変更していません。反映するには ql setup {} を実行してください。", "No settings changed. To apply these changes, run ql setup {}"),
    ("設定を確認しました。新たに ssh {} でログインして ql を使えます。", "Setup verified. Start a new session with ssh {} to use ql."),
    ("SSH の登録名を確認してください", "Check the SSH host alias"),
    ("ql の SSH 設定が途中で切れています", "The ql SSH configuration is incomplete"),
    ("ql の SSH 設定の終端が見つかりません", "The end of the ql SSH configuration block is missing"),
    ("ql の SSH 設定が編集されています。手元で対象範囲を確認してください", "The ql SSH block has changed. Check it in your local SSH configuration."),
    ("本人が所有する通常ファイルだけを変更できます。{}", "Only regular files that you own can be changed. Check {}"),
    ("保存先がありません", "No destination specified"),
    ("編集中に {} が変更されました", "{} changed while ql was editing the file"),
    ("SSH 設定の確認（Match sessiontype 対応の OpenSSH が必要です）に失敗しました。", "SSH configuration check failed. Use an OpenSSH client that supports Match sessiontype."),
    ("対話用の端末を確保できません。既存の SSH 設定で RequestTTY を確認してください", "Cannot allocate an interactive terminal. Check RequestTTY in your SSH configuration."),
    ("既存の SSH 設定と両立できません。RemoteCommand、ClearAllForwardings と送信先ユーザーを確認してください", "Conflicting SSH settings. Check RemoteCommand, ClearAllForwardings and the remote user."),
    ("接続先の ql の確認に失敗しました。", "Cannot find or run ql on the remote host."),
    ("SSH 先の出力を解釈できません。非対話シェルの標準出力を確認してください", "Unexpected SSH output. Check what the remote shell prints in non-interactive mode."),
    ("SSH の Unix ソケット転送（AllowStreamLocalForwarding と手元の ql を確認してください）に失敗しました。", "SSH socket forwarding failed. Check AllowStreamLocalForwarding and your local ql installation."),
    ("ql の待受の解除に失敗しました。", "Cannot unload the ql display service."),
    ("ql の待受の登録に失敗しました。", "Cannot load the ql display service."),
    ("ql のユーザーサービスの更新に失敗しました。", "Cannot reload the ql user service."),
    ("ql のユーザーサービスの設定に失敗しました。", "Cannot configure the ql user service."),
    ("手元の表示用ソケットがまだ開いていません。ログイン後にもう一度実行してください", "The local display socket is unavailable. Sign in to your desktop and try again."),
    ("待受の復元処理も失敗しました。", "Restoring the previous display service also failed."),
    ("ql の実行パスが UTF-8 ではありません", "The ql executable path must be UTF-8"),
    ("実行パスが正しくありません", "Invalid executable path"),
    ("{} は ql の管理外です", "{} is not managed by ql"),
    ("この接続先には ql の設定がありません", "No ql configuration for this host"),
    ("待受の設定が変わりました", "The display service configuration changed"),
    // 接続経路
    ("SSH の接続先はホスト名、別名または user@host で指定してください", "Use a hostname, SSH alias or user@host"),
    ("転送名を作成できません", "Cannot generate a forwarding ID"),
    ("HOME が未設定です", "HOME is not set"),
    ("HOME には絶対パスを指定してください", "Set HOME to an absolute path"),
    ("{} は本人専用のディレクトリにしてください（権限 700）", "Make {} a private directory owned by you with permissions 700"),
    ("ssh {} を起動できません", "Cannot run ssh {}"),
    ("SSH の標準出力を開けません", "Cannot open standard output from SSH"),
    ("SSH の標準入力を開けません", "Cannot open standard input to SSH"),
    ("ssh {} で ql に接続できません", "Cannot connect to ql using ssh {}"),
    ("SSH の応答が正しくありません。両側の ql の版とログイン時の標準出力を確認してください", "Unexpected SSH reply. Check both ql versions and any output printed at login."),
    ("転送口 {} に接続できません", "Cannot connect to the forwarded socket {}"),
    ("手元の ql が転送に応答しません", "Local ql did not respond to the forwarded request"),
    ("ql の転送方式が異なります。両側の ql を更新してください", "Incompatible ql protocols. Update ql on both computers."),
    ("ql の転送要求が正しくありません", "Invalid ql forwarding request"),
    ("図の表示を終了しました（{}）", "The plot window exited ({})"),
    ("SSH の接続識別情報がありません", "Missing SSH connection information"),
    ("不正な転送引数です", "Invalid forwarding arguments"),
    ("転送先が Unix ソケットではありません", "The forwarding target is not a Unix socket"),
    ("この SSH 接続で転送口を確保できません。別のログインと重なった場合は再接続し、続く場合は AllowStreamLocalForwarding を確認してください", "Cannot reserve a socket for this SSH session. If you started two sessions at once, reconnect. Otherwise check AllowStreamLocalForwarding."),
    ("転送用のパスは UTF-8 で指定してください", "Use a UTF-8 path for SSH forwarding"),
    ("SSH の転送名に使えないパスです", "Invalid path for SSH forwarding"),
    ("SSH 転送口のパスが長すぎます（103 バイトまで）", "SSH forwarding paths must be 103 bytes or shorter"),
    ("この SSH 接続には ql の表示経路がありません", "No ql display available for this SSH session"),
    ("この SSH 接続の転送情報を確認できません", "Cannot verify forwarding for this SSH session"),
    ("このログインとは異なる SSH 経路です", "This display belongs to a different SSH login"),
    // 既存セッションからの接続
    ("HOST は SSH の接続先の別名です。", "Replace HOST with your SSH alias."),
    ("手元で ql setup {} を実行して再ログインするか、ql {}:/path/to/data.nc を使ってください。", "Run ql setup {} locally and reconnect, or use ql {}:/path/to/data.nc"),
    ("手元の別端末で ql attach {} {} を実行してください。Ctrl+C で中止できます。", "Run ql attach {} {} in another local terminal. Press Ctrl+C to cancel."),
    ("待機中の図に接続できません", "Cannot connect to the waiting plot"),
    ("指定された待機番号を確認してください", "Check the waiting plot ID"),
    ("待機番号が正しくありません", "Invalid waiting plot ID"),
    ("このユーザーが接続待ちにしている図はありません", "No plots are waiting for this user"),
    ("待機中の図が複数あります。ql attach HOST 番号 で選択してください。", "Several plots are waiting. Run ql attach HOST ID to select one."),
];

#[cfg(test)]
mod tests {
    #[test]
    fn english_messages_preserve_paths_and_session_ids() {
        for &(ja, en) in super::MESSAGES {
            assert_eq!(
                crate::i18n::translated(&ja.replace("{}", "test_ID")),
                en.replace("{}", "test_ID")
            );
        }
    }
}
