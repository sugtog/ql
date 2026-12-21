#!/bin/sh
# ロゴ更新時のみ、macOS 26 以降の通常のアイコン表示で実行する。
# https://developer.apple.com/design/human-interface-guidelines/app-icons/
set -eu
cd "$(dirname "$0")/.."
tmp=$(mktemp -d)
trap 'rm -r "$tmp"' EXIT
app="$tmp/ql.app"
mkdir -p "$tmp/AppIcon.iconset" "$app/Contents/Resources" "$app/Contents/MacOS"
cp target/release/ql "$app/Contents/MacOS/ql"

# 角丸や余白を描き込まず、正方形の原画を各解像度で渡す。
for n in 16 32 128 256 512; do
    stem="$tmp/AppIcon.iconset/icon_${n}x${n}"
    rsvg-convert -w "$n" -o "$stem.png" assets/ql_logo.svg
    rsvg-convert -w "$((2*n))" -o "$stem@2x.png" assets/ql_logo.svg
done
iconutil -c icns -o "$app/Contents/Resources/AppIcon.icns" "$tmp/AppIcon.iconset"
cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>org.ql.icon-preview</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleExecutable</key><string>ql</string>
<key>CFBundleIconFile</key><string>AppIcon.icns</string>
</dict></plist>
PLIST

# 単体実行の ql でも Dock に同じ形を渡せるよう、OS が描画した結果を保存する。
swift - "$app" <<'SWIFT'
import AppKit
let path = URL(fileURLWithPath: CommandLine.arguments[1]).resolvingSymlinksInPath().path
let icon = NSWorkspace.shared.icon(forFile: path)
icon.size = NSSize(width: 1024, height: 1024)
let rep = NSBitmapImageRep(data: icon.tiffRepresentation!)!
guard rep.pixelsWide == 1024, rep.pixelsHigh == 1024,
      rep.colorAt(x: 0, y: 0)!.alphaComponent == 0,
      let blue = rep.colorAt(x: 512, y: 170)?.usingColorSpace(.sRGB),
      blue.blueComponent - blue.redComponent > 0.5 else {
    print("macOS の標準表示で ql のアイコンを取得できませんでした")
    exit(1)
}
let png = rep.representation(using: .png, properties: [:])!
try png.write(to: URL(fileURLWithPath: "assets/ql_mac.png"), options: .atomic)
SWIFT
