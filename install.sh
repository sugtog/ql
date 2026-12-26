#!/bin/sh
# ソースと配布用アーカイブで同じ導入手順を使う。
set -eu

usage() {
    cat <<'EOF'
./install.sh                 導入・更新（bin/vl がなければソースからビルド）
./install.sh --binary FILE   指定した実行ファイルを使って導入・更新
./install.sh --path [SHELL]  導入先をシェルの起動時に PATH に追加（既定は $SHELL）
./install.sh --uninstall     このスクリプトで導入した vl を削除

導入先は $PREFIX/bin/vl。PREFIX の既定値は $HOME/.local です。
EOF
}

fail() {
    printf 'install.sh: %s\n' "$*" >&2
    exit 1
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
dest=$prefix/bin/vl
record=$prefix/share/viloka/install.cksum

file_id() {
    case "$(uname -s)" in
        Darwin) stat -f '%d:%i' "$1" ;;
        Linux) stat -c '%d:%i' "$1" ;;
        *) fail "導入先のファイルを確認できません。" ;;
    esac
}

# 記録と実行ファイルが一致する場合だけ、この導入先を更新・削除する。
check_install() {
    managed=no
    sum= dest_id= record_id=
    if [ -L "$record" ] || { [ -e "$record" ] && [ ! -f "$record" ]; }; then
        fail "導入記録を確認してください。$record"
    fi
    if [ -f "$record" ]; then
        [ -f "$dest" ] && [ ! -L "$dest" ] ||
            fail "導入記録と実行ファイルが一致しません。$dest"
        sum=$(cksum < "$dest")
        printf 'viloka-v1 %s\n' "$sum" | cmp -s - "$record" ||
            fail "導入記録と実行ファイルが一致しません。$record"
        dest_id=$(file_id "$dest") || fail "実行ファイルを確認できません。$dest"
        record_id=$(file_id "$record") || fail "導入記録を確認できません。$record"
        managed=yes
    elif [ -e "$dest" ] || [ -L "$dest" ]; then
        fail "既存の $dest は上書きできません。別の PREFIX を指定してください。"
    fi
}

# PATH のシンボリックリンクが導入先を指す場合も同じ実行ファイルとみなす。
points_to_dest() (
    path=$1
    case "$path" in /*) ;; *) path=$PWD/$path ;; esac
    while [ -L "$path" ]; do
        link=$(readlink "$path") || return 1
        case "$link" in
            /*) path=$link ;;
            *) path=$(dirname "$path")/$link ;;
        esac
    done
    [ "${path##*/}" = vl ] && [ "$(dirname "$path")" -ef "$prefix/bin" ]
)

check_install
if [ "$remove" = yes ]; then
    [ "$managed" = yes ] || fail "この手順で導入したファイルと確認できないため、削除しません。$dest"
    rm "$dest" "$record"
    rmdir "$prefix/share/viloka" 2>/dev/null || :
    printf '%s を削除しました。\n' "$dest"
    exit 0
fi

# PATH にある別の vl を隠さない。--path でも同じ確認を行う。
if other=$(command -v vl); then
    [ "$managed" = yes ] && points_to_dest "$other" ||
        fail "PATH に別の vl があります。$other"
fi
initial_state="$managed:$sum:$dest_id:$record_id"
initial_sum=$sum
initial_record_id=$record_id

# 起動ファイルを編集するのは、導入後に --path を指定したときだけ。
# $HOME と $PATH は端末の起動時に展開する。
# shellcheck disable=SC2016
if [ "${1-}" = --path ]; then
    [ "$managed" = yes ] && [ -x "$dest" ] || fail "$dest がありません。先に ./install.sh を実行してください。"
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
        printf '\n# Viloka\n%s\n' "$line" >> "$rc"
        printf '%s に PATH の設定を追加しました。\n' "$rc"
    done
    printf '新しい端末を開くか、SSH でログインし直すと設定が反映されます。\n'
    exit 0
fi

root=$(CDPATH='' cd -P "$(dirname "$0")" && pwd)
if [ -z "$binary" ]; then
    if [ -f "$root/bin/vl" ]; then
        binary=$root/bin/vl
    else
        [ -f "$root/Cargo.toml" ] || fail "bin/vl または Cargo.toml が必要です。"
        command -v cargo >/dev/null || fail "ビルドには Rust と Cargo が必要です。README.md を参照してください。"
        target=${CARGO_TARGET_DIR:-target}
        case "$target" in /*) ;; *) target=$root/$target ;; esac
        (cd "$root" && cargo build --release --locked --target-dir "$target" --bin vl)
        binary=$target/${CARGO_BUILD_TARGET:+$CARGO_BUILD_TARGET/}release/vl
    fi
fi
case "$binary" in /*) ;; *) binary=$PWD/$binary ;; esac
[ -f "$binary" ] || fail "実行ファイルが見つかりません。$binary"

# 起動に失敗しても旧版を残す。実行中の vl も上書きせず、同じディレクトリ内で差し替える。
mkdir -p "$prefix/bin" "$prefix/share/viloka"
stage=$(mktemp -d "$prefix/bin/.vl.XXXXXXXX")
staged=$stage/vl
backup=
note=
cleanup() {
    rm -f "$staged"
    if [ -n "$backup" ]; then rm -f "$backup"; fi
    if [ -n "$note" ]; then rm -f "$note"; fi
    rmdir "$stage" 2>/dev/null || :
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
cp "$binary" "$staged"
chmod 755 "$staged"
version=$("$staged" --version) || fail "起動できません。OS、CPU と共有ライブラリを確認してください。"
case "$version" in *'
'*) fail "Viloka のバージョンを確認できません。$binary" ;; esac
printf '%s\n' "$version" | LC_ALL=C grep -Eq '^Viloka [0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.+-]+)?$' ||
    fail "Viloka のバージョンを確認できません。$binary"
if [ -n "${VILOKA_INSTALL_VERSION:-}" ] && [ "$version" != "Viloka $VILOKA_INSTALL_VERSION" ]; then
    fail "取得した Viloka のバージョンが配布物と一致しません。"
fi
note=$(mktemp "$prefix/share/viloka/.install.XXXXXXXX")
sum=$(cksum < "$staged")
printf 'viloka-v1 %s\n' "$sum" > "$note"
# ビルドや起動確認の間に導入先が変わっていないか再確認する。
check_unchanged() {
    check_install
    [ "$managed:$sum:$dest_id:$record_id" = "$initial_state" ] ||
        fail "導入先が変更されました。$dest"
}
check_unchanged
if [ "$managed" = no ]; then
    # link は既存のファイルやリンクを置き換えない。
    link "$staged" "$dest" || fail "導入先が変更されました。$dest"
    if ! link "$note" "$record"; then
        if [ ! -L "$dest" ] && [ "$dest" -ef "$staged" ]; then rm "$dest"; fi
        fail "導入記録を保存できません。$record"
    fi
else
    link "$dest" "$stage/previous" || fail "旧版を保存できません。$dest"
    backup=$stage/previous
    check_unchanged
    new_id=$(file_id "$staged")
    mv -f "$staged" "$dest"
    # 記録を差し替えられないときは、まだ自分の新版である場合だけ旧版に戻す。
    if [ -L "$record" ] || [ ! -f "$record" ] ||
        [ "$(file_id "$record")" != "$initial_record_id" ] ||
        ! printf 'viloka-v1 %s\n' "$initial_sum" | cmp -s - "$record" ||
        ! mv -f "$note" "$record"; then
        if [ ! -L "$dest" ] && [ -f "$dest" ] && [ "$(file_id "$dest")" = "$new_id" ]; then
            if mv -f "$backup" "$dest"; then
                backup=
                fail "導入記録を保存できなかったため、旧版に戻しました。"
            fi
        fi
        saved_backup=$backup
        backup=
        fail "旧版を自動復元できません。$saved_backup を確認してください。"
    fi
fi
printf '%s を %s に導入しました。\n' "$version" "$dest"
if other=$(command -v vl); then
    points_to_dest "$other" ||
        printf 'PATH に別の vl があります。%s\n' "$other" >&2
else
    printf '新しい端末でも vl を使うには ./install.sh --path を実行してください。\n'
fi
