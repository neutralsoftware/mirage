set -eu
cd "$(dirname "$0")/.."
cargo build --locked -p mirage-app -p mirage-mcp
bundle=target/Mirage.app
contents="$bundle/Contents"
mkdir -p "$contents/MacOS" "$contents/Resources" target/Mirage.iconset
swift packaging/Icon.swift
for n in 16 32 128 256 512; do
    sips -z "$n" "$n" target/icon.png --out "target/Mirage.iconset/icon_${n}x${n}.png" >/dev/null
    sips -z "$((n*2))" "$((n*2))" target/icon.png --out "target/Mirage.iconset/icon_${n}x${n}@2x.png" >/dev/null
done
iconutil -c icns target/Mirage.iconset -o "$contents/Resources/Mirage.icns"
cp target/debug/mirage-app "$contents/MacOS/Mirage"
cp target/debug/mirage-mcp "$contents/MacOS/"
clang -O0 packaging/sample.c -o target/series
cp target/series "$contents/Resources/series.bin"
chmod 644 "$contents/Resources/series.bin"
cp README.md "$contents/Resources/"
cat > "$contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleName</key><string>Mirage</string>
<key>CFBundleExecutable</key><string>Mirage</string>
<key>CFBundleIdentifier</key><string>dev.mirage.desktop</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleIconFile</key><string>Mirage</string>
<key>CFBundleShortVersionString</key><string>0.1.0</string>
<key>CFBundleVersion</key><string>1</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
plutil -lint "$contents/Info.plist"
codesign --force -s - "$contents/MacOS/mirage-mcp"
codesign --force -s - "$bundle"
codesign --verify --deep --strict "$bundle"
ditto -c -k --keepParent "$bundle" site/Mirage-macOS.zip
