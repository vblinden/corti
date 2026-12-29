#!/bin/bash
# Dev launch with the real app icon: `blood run` execs a bare binary from its cache,
# so macOS shows a generic Dock icon. This script instead assembles/refreshes
# .build/Corti.app (binary + engine sidecar + AppIcon.icns) and opens the bundle.
set -euo pipefail
cd "$(dirname "$0")/.."

blood build -o .build/corti
cargo build --release --manifest-path engine/Cargo.toml

APP=.build/Corti.app
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp .build/corti "$APP/Contents/MacOS/corti"
cp engine/target/release/corti-engine "$APP/Contents/MacOS/corti-engine"
cp docs/AppIcon.icns "$APP/Contents/Resources/AppIcon.icns"
cat > "$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>en</string>
	<key>CFBundleExecutable</key>
	<string>corti</string>
	<key>CFBundleIconFile</key>
	<string>AppIcon</string>
	<key>CFBundleIdentifier</key>
	<string>com.vblinden.corti</string>
	<key>CFBundleName</key>
	<string>Corti</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>0.1.0</string>
	<key>CFBundleVersion</key>
	<string>1</string>
	<key>LSMinimumSystemVersion</key>
	<string>15.0</string>
	<key>NSHighResolutionCapable</key>
	<true/>
</dict>
</plist>
PLIST
plutil -lint "$APP/Contents/Info.plist" >/dev/null

# Restart a running bundle instance so the freshly built binary is the one that runs.
pkill -f 'Corti\.app/Contents/MacOS/corti' 2>/dev/null || true
sleep 1
open "$APP"
echo "Opened $APP (close the window to quit; engine + Soloist shut down with it)"
