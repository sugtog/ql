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
    ("{} で vl 用の設定を登録します。", "Add the following vl settings to {}"),
    ("{} を解除します。", "Remove {}"),
    ("{} を登録します。", "Install {}"),
    ("設定は変更していません。反映するには vl setup {} を実行してください。", "No settings changed. To apply these changes, run vl setup {}"),
    ("設定を確認しました。新たに ssh {} でログインして vl を使えます。", "Setup verified. Start a new session with ssh {} to use vl."),
    ("SSH の登録名を確認してください", "Check the SSH host alias"),
    ("vl の SSH 設定が途中で切れています", "The vl SSH configuration is incomplete"),
    ("vl の SSH 設定の終端が見つかりません", "The end of the vl SSH configuration block is missing"),
    ("vl の SSH 設定が編集されています。手元で対象範囲を確認してください", "The vl SSH block has changed. Check it in your local SSH configuration."),
    ("本人が所有する通常ファイルだけを変更できます。{}", "Only regular files that you own can be changed. Check {}"),
    ("保存先がありません", "No destination specified"),
    ("編集中に {} が変更されました", "{} changed while vl was editing the file"),
    ("SSH 設定の確認（Match sessiontype 対応の OpenSSH が必要です）に失敗しました。", "SSH configuration check failed. Use an OpenSSH client that supports Match sessiontype."),
    ("対話用の端末を確保できません。既存の SSH 設定で RequestTTY を確認してください", "Cannot allocate an interactive terminal. Check RequestTTY in your SSH configuration."),
    ("既存の SSH 設定と両立できません。RemoteCommand、ClearAllForwardings と送信先ユーザーを確認してください", "Conflicting SSH settings. Check RemoteCommand, ClearAllForwardings and the remote user."),
    ("接続先の vl の確認に失敗しました。", "Cannot find or run vl on the remote host."),
    ("SSH 先の出力を解釈できません。非対話シェルの標準出力を確認してください", "Unexpected SSH output. Check what the remote shell prints in non-interactive mode."),
    ("SSH の Unix ソケット転送（AllowStreamLocalForwarding と手元の vl を確認してください）に失敗しました。", "SSH socket forwarding failed. Check AllowStreamLocalForwarding and your local vl installation."),
    ("vl の待受の解除に失敗しました。", "Cannot unload the vl display service."),
    ("vl の待受の登録に失敗しました。", "Cannot load the vl display service."),
    ("vl のユーザーサービスの更新に失敗しました。", "Cannot reload the vl user service."),
    ("vl のユーザーサービスの設定に失敗しました。", "Cannot configure the vl user service."),
    ("手元の表示用ソケットがまだ開いていません。ログイン後にもう一度実行してください", "The local display socket is unavailable. Sign in to your desktop and try again."),
    ("待受の復元処理も失敗しました。", "Restoring the previous display service also failed."),
    ("vl の実行パスが UTF-8 ではありません", "The vl executable path must be UTF-8"),
    ("実行パスが正しくありません", "Invalid executable path"),
    ("{} は vl の管理外です", "{} is not managed by vl"),
    ("この接続先には vl の設定がありません", "No vl configuration for this host"),
    ("待受の設定が変わりました", "The display service configuration changed"),
    ("同名の別サービスが登録されています。{}", "A different service is registered under the same name. {}"),
    ("サービスの登録元を確認できません", "Cannot verify the service definition's source"),
    ("vl の待受の確認に失敗しました。", "Cannot inspect the vl display service."),
    ("vl のユーザーサービスの確認に失敗しました。", "Cannot inspect the vl user service."),
    // 接続経路
    ("SSH の接続先はホスト名、別名または user@host で指定してください", "Use a hostname, SSH alias or user@host"),
    ("転送名を作成できません", "Cannot generate a forwarding ID"),
    ("HOME が未設定です", "HOME is not set"),
    ("HOME には絶対パスを指定してください", "Set HOME to an absolute path"),
    ("{} は本人専用のディレクトリにしてください（権限 700）", "Make {} a private directory owned by you with permissions 700"),
    ("ssh {} を起動できません", "Cannot run ssh {}"),
    ("SSH の標準出力を開けません", "Cannot open standard output from SSH"),
    ("SSH の標準入力を開けません", "Cannot open standard input to SSH"),
    ("ssh {} で vl に接続できません", "Cannot connect to vl using ssh {}"),
    ("SSH の応答が正しくありません。両側の vl の版とログイン時の標準出力を確認してください", "Unexpected SSH reply. Check both vl versions and any output printed at login."),
    ("転送口 {} に接続できません", "Cannot connect to the forwarded socket {}"),
    ("手元の vl が転送に応答しません", "Local vl did not respond to the forwarded request"),
    ("vl の転送方式が異なります。両側の vl を更新してください", "Incompatible vl protocols. Update vl on both computers."),
    ("vl の転送要求が正しくありません", "Invalid vl forwarding request"),
    ("図の表示を終了しました（{}）", "The plot window exited ({})"),
    ("SSH の接続識別情報がありません", "Missing SSH connection information"),
    ("不正な転送引数です", "Invalid forwarding arguments"),
    ("転送先が Unix ソケットではありません", "The forwarding target is not a Unix socket"),
    ("この SSH 接続で転送口を確保できません。別のログインと重なった場合は再接続し、続く場合は AllowStreamLocalForwarding を確認してください", "Cannot reserve a socket for this SSH session. If you started two sessions at once, reconnect. Otherwise check AllowStreamLocalForwarding."),
    ("転送用のパスは UTF-8 で指定してください", "Use a UTF-8 path for SSH forwarding"),
    ("SSH の転送名に使えないパスです", "Invalid path for SSH forwarding"),
    ("SSH 転送口のパスが長すぎます（103 バイトまで）", "SSH forwarding paths must be 103 bytes or shorter"),
    ("この SSH 接続には vl の表示経路がありません", "No vl display available for this SSH session"),
    ("この SSH 接続の転送情報を確認できません", "Cannot verify forwarding for this SSH session"),
    ("このログインとは異なる SSH 経路です", "This display belongs to a different SSH login"),
    // 既存セッションからの接続
    ("HOST は SSH の接続先の別名です。", "Replace HOST with your SSH alias."),
    ("手元で vl setup {} を実行して再ログインするか、vl {}:/path/to/data.nc を使ってください。", "Run vl setup {} locally and reconnect, or use vl {}:/path/to/data.nc"),
    ("手元の別端末で vl attach {} {} を実行してください。Ctrl+C で中止できます。", "Run vl attach {} {} in another local terminal. Press Ctrl+C to cancel."),
    ("待機中の図に接続できません", "Cannot connect to the waiting plot"),
    ("指定された待機番号を確認してください", "Check the waiting plot ID"),
    ("待機番号が正しくありません", "Invalid waiting plot ID"),
    ("このユーザーが接続待ちにしている図はありません", "No plots are waiting for this user"),
    ("待機中の図が複数あります。vl attach HOST 番号 で選択してください。", "Several plots are waiting. Run vl attach HOST ID to select one."),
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
