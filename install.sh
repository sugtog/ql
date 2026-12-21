#!/bin/sh
# ソースと配布用アーカイブで同じ導入手順を使う。
set -eu

usage() {
    cat <<'EOF'
./install.sh                 導入・更新（bin/ql がなければソースからビルド）
./install.sh --binary FILE   指定した実行ファイルを使って導入・更新
./install.sh --path [SHELL]  導入先をシェルの起動時に PATH に追加（既定は $SHELL）
./install.sh --uninstall     このスクリプトで導入した ql を削除

導入先は $PREFIX/bin/ql。PREFIX の既定値は $HOME/.local です。
EOF
}

fail() {
    printf 'install.sh: %s\n' "$*" >&2
    exit 1
}

confirm() {
    printf '%s [y/N] ' "$1" >&2
    if [ -t 0 ] && IFS= read -r reply; then
        case "$reply" in
            y|Y|yes|YES) return ;;
        esac
    fi
    fail "変更を取りやめました。"
}

binary=
remove=no
case "$#:${1-}" in
    0:) ;;
    1:-h|1:--help) usage; exit 0 ;;
    1:--uninstall) remove=yes ;;
    1:--path|2:--path) ;;
    2:--binary) binary=$2; [ -n "$binary" ] || fail "実行ファイルを指定してください。" ;;
    *) usage >&2; exit 2 ;;
esac

prefix=${PREFIX:-${HOME:?HOME または PREFIX を指定してください。}/.local}
case "$prefix" in
    /*) prefix=${prefix%/} ;;
    *) fail "PREFIX には絶対パスを指定してください。" ;;
esac
dest=$prefix/bin/ql
record=$prefix/share/ql/install.cksum

# 起動ファイルを編集するのは、導入後に --path を指定したときだけ。
# $HOME と $PATH は端末の起動時に展開する。
# shellcheck disable=SC2016
if [ "${1-}" = --path ]; then
    [ -x "$dest" ] || fail "$dest がありません。先に ./install.sh を実行してください。"
    shell=${2:-${SHELL:-}}
    if [ -z "$shell" ]; then
        case "$(uname -s)" in
            Linux) shell=$(getent passwd "$(id -u)" | cut -d: -f7) ;;
            Darwin) shell=$(dscl . -read "/Users/$(id -un)" UserShell | awk '{print $2}') ;;
        esac
    fi
    shell=${shell##*/}
    dir=$prefix/bin
    case "$dir" in *:*|*'
'*) fail "PATH に指定できないディレクトリです。" ;; esac
    if [ "$dir" = "$HOME/.local/bin" ]; then
        dir='"$HOME/.local/bin"'
    else
        # カスタムの導入先はシェルに展開させず、文字列として保存する。
        case "$shell" in
            fish) dir=$(printf '%s' "$dir" | sed 's/\\/\\\\/g') ;;
            tcsh|csh) dir=$(printf '%s' "$dir" | sed 's/!/\\!/g') ;;
        esac
        dir="'$(printf '%s' "$dir" | sed "s/'/'\\\\''/g")'"
    fi
    line=$(printf 'case ":${PATH-}:" in *:%s:*) ;; *) export PATH=%s${PATH:+":$PATH"} ;; esac' "$dir" "$dir")
    case "$shell" in
        zsh) set -- "${ZDOTDIR:-$HOME}/.zshrc" ;;
        bash)
            # ログイン時は先に見つかったファイルだけを読む。既存の設定を隠さない。
            for login in "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile"; do
                [ ! -r "$login" ] || break
            done
            set -- "$HOME/.bashrc" "$login"
            ;;
        sh|dash|ksh) set -- "$HOME/.profile" ;;
        fish)
            set -- "${XDG_CONFIG_HOME:-$HOME/.config}/fish/config.fish"
            line=$(printf 'contains -- %s $PATH; or set -gx PATH %s $PATH' "$dir" "$dir")
            ;;
        tcsh|csh)
            if [ "$shell" = tcsh ] && [ -f "$HOME/.tcshrc" ]; then
                set -- "$HOME/.tcshrc"
            else
                set -- "$HOME/.cshrc"
            fi
            # csh の !~ は引用符内でもパターンを解釈する。
            pattern=$(printf '%s' "$dir" | sed 's/[[*?]/[&]/g')
            line=$(printf 'if ( ":${PATH}:" !~ *:%s:* ) setenv PATH %s:"$PATH"' "$pattern" "$dir")
            ;;
        *) fail "シェルを指定してください（zsh, bash, sh, dash, ksh, fish, tcsh, csh）。" ;;
    esac
    for rc do
        mkdir -p "$(dirname "$rc")"
        if [ -e "$rc" ] || [ -L "$rc" ]; then
            [ -f "$rc" ] && [ -r "$rc" ] || fail "起動ファイルを確認してください。$rc"
            grep -Fqx "$line" "$rc" && continue
        fi
        printf '\n# ql\n%s\n' "$line" >> "$rc"
        printf '%s に PATH の設定を追加しました。\n' "$rc"
    done
    printf '新しい端末を開くか、SSH でログインし直すと設定が反映されます。\n'
    exit 0
fi

# 名前の同じ別のコマンドや、利用者が差し替えた実行ファイルを自動では消さない。
managed=no
if [ -L "$record" ] || { [ -e "$record" ] && [ ! -f "$record" ]; }; then
    fail "導入記録を保存できません。$record を確認してください。"
fi
if [ -f "$record" ]; then
    IFS= read -r saved < "$record" || fail "導入記録を読み取れません。$record"
    case "$saved" in
        'ql-v1 '*) ;;
        *) fail "別のファイルがあるため中止しました。$record" ;;
    esac
    if [ -f "$dest" ] && [ ! -L "$dest" ] && [ "$saved" = "ql-v1 $(cksum < "$dest")" ]; then
        managed=yes
    fi
fi

if [ "$remove" = yes ]; then
    [ "$managed" = yes ] || fail "この手順で導入したファイルと確認できないため、削除しません。$dest"
    rm "$dest" "$record"
    rmdir "$prefix/share/ql" 2>/dev/null || :
    printf '%s を削除しました。\n' "$dest"
    exit 0
fi

if [ "$managed" = no ]; then
    if [ -d "$dest" ]; then
        fail "$dest はディレクトリです。別の PREFIX を指定してください。"
    elif [ -e "$dest" ] || [ -L "$dest" ]; then
        confirm "既存の $dest を置き換えますか？"
    elif other=$(command -v ql); then
        confirm "同名のコマンド $other があります。これを残して $dest に導入しますか？"
    fi
fi

root=$(CDPATH='' cd -P "$(dirname "$0")" && pwd)
if [ -z "$binary" ]; then
    if [ -f "$root/bin/ql" ]; then
        binary=$root/bin/ql
    else
        [ -f "$root/Cargo.toml" ] || fail "bin/ql または Cargo.toml が必要です。"
        command -v cargo >/dev/null || fail "ビルドには Rust と Cargo が必要です。README.md を参照してください。"
        target=${CARGO_TARGET_DIR:-target}
        case "$target" in /*) ;; *) target=$root/$target ;; esac
        (cd "$root" && cargo build --release --locked --target-dir "$target" --bin ql)
        binary=$target/${CARGO_BUILD_TARGET:+$CARGO_BUILD_TARGET/}release/ql
    fi
fi
case "$binary" in /*) ;; *) binary=$PWD/$binary ;; esac
[ -f "$binary" ] || fail "実行ファイルが見つかりません。$binary"

# 起動に失敗しても旧版を残す。実行中の ql も上書きせず、同じディレクトリ内で差し替える。
mkdir -p "$prefix/bin" "$prefix/share/ql"
staged=$(mktemp "$prefix/bin/.ql.XXXXXXXX")
note=
cleanup() {
    if [ -n "$staged" ]; then rm -f "$staged"; fi
    if [ -n "$note" ]; then rm -f "$note"; fi
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
cp "$binary" "$staged"
chmod 755 "$staged"
version=$("$staged" --version) || fail "起動できません。OS、CPU と共有ライブラリを確認してください。"
case "$version" in 'ql '[0-9]*) ;; *) fail "ql のバージョンを確認できません。$binary" ;; esac
if [ -n "${QL_INSTALL_VERSION:-}" ] && [ "$version" != "ql $QL_INSTALL_VERSION" ]; then
    fail "取得した ql のバージョンが配布物と一致しません。"
fi
note=$(mktemp "$prefix/share/ql/.install.XXXXXXXX")
sum=$(cksum < "$staged")
printf 'ql-v1 %s\n' "$sum" > "$note"
mv -f "$staged" "$dest"
staged=
mv -f "$note" "$record"
note=
printf '%s を %s に導入しました。\n' "$version" "$dest"
if [ "$(command -v ql || :)" != "$dest" ]; then
    printf '新しい端末でも ql を使うには ./install.sh --path を実行してください。\n'
fi
