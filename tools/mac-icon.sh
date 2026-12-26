#!/bin/sh
# ロゴ更新時のみ、macOS 26 以降の通常のアイコン表示で実行する。
# https://developer.apple.com/design/human-interface-guidelines/app-icons/
set -eu
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -r "$tmp"' EXIT
for suffix in '' -alt; do
    app="$tmp/Viloka$suffix.app"
    set_dir="$tmp/AppIcon$suffix.iconset"
    mkdir -p "$set_dir" "$app/Contents/Resources" "$app/Contents/MacOS"
    cp "${CARGO_TARGET_DIR:-target}/release/vl" "$app/Contents/MacOS/vl"

    # 角丸や余白を描き込まず、正方形の原画を各解像度で渡す。
    for n in 16 32 128 256 512; do
        stem="$set_dir/icon_${n}x${n}"
        rsvg-convert -w "$n" -o "$stem.png" "assets/app-icon$suffix.svg"
        rsvg-convert -w "$((2*n))" -o "$stem@2x.png" "assets/app-icon$suffix.svg"
    done
    iconutil -c icns -o "$app/Contents/Resources/AppIcon.icns" "$set_dir"
    cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>org.viloka.icon-preview$suffix</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleExecutable</key><string>vl</string>
<key>CFBundleIconFile</key><string>AppIcon.icns</string>
</dict></plist>
PLIST

    # 単体実行の vl でも Dock に同じ形を渡せるよう、OS が描画した結果を保存する。
    swift - "$app" "assets/app-icon-mac$suffix.png" <<'SWIFT'
import AppKit
let path = URL(fileURLWithPath: CommandLine.arguments[1]).resolvingSymlinksInPath().path
let icon = NSWorkspace.shared.icon(forFile: path)
icon.size = NSSize(width: 1024, height: 1024)
let rep = NSBitmapImageRep(data: icon.tiffRepresentation!)!
guard rep.pixelsWide == 1024, rep.pixelsHigh == 1024,
      rep.colorAt(x: 0, y: 0)!.alphaComponent == 0,
      rep.colorAt(x: 512, y: 512)?.alphaComponent == 1 else {
    print("macOS の標準表示で Viloka のアイコンを取得できませんでした")
    exit(1)
}
let png = rep.representation(using: .png, properties: [:])!
try png.write(to: URL(fileURLWithPath: CommandLine.arguments[2]), options: .atomic)
SWIFT
done
