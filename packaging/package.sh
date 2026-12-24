#!/bin/bash
# Builds target/Mirage.app and the download for the website. Runs on macOS.
set -eu
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
cargo build --release --locked -p mirage-app -p mirage-mcp
bundle=target/Mirage.app
contents="$bundle/Contents"
rm -rf "$bundle"
mkdir -p "$contents/MacOS" "$contents/Resources" target/Mirage.iconset
swift packaging/Icon.swift
for n in 16 32 128 256 512; do
    sips -z "$n" "$n" target/icon.png --out "target/Mirage.iconset/icon_${n}x${n}.png" >/dev/null
    sips -z "$((n*2))" "$((n*2))" target/icon.png --out "target/Mirage.iconset/icon_${n}x${n}@2x.png" >/dev/null
done
iconutil -c icns target/Mirage.iconset -o "$contents/Resources/Mirage.icns"
cp target/release/mirage-app "$contents/MacOS/Mirage"
cp target/release/mirage-mcp "$contents/MacOS/"
mkdir "$contents/Resources/bin"
cp packaging/mirage "$contents/Resources/bin/"
cp docs/getting-started.md crates/mirage-app/assets/fonts/OFL.txt "$contents/Resources/"
cat > "$contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleName</key><string>Mirage</string>
<key>CFBundleExecutable</key><string>Mirage</string>
<key>CFBundleIdentifier</key><string>dev.mirage.desktop</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleIconFile</key><string>Mirage</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$version</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
plutil -lint "$contents/Info.plist"
codesign --force -s - "$contents/MacOS/mirage-mcp"
codesign --force -s - "$bundle"
codesign --verify --deep --strict "$bundle"
python3 packaging/guide.py
ditto -c -k --keepParent "$bundle" site/Mirage-macOS.zip
