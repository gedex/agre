#!/bin/sh
# Builds agre.app from compiled binaries: scripts/bundle-app.sh <bin-dir> <out-dir> <version>
# <bin-dir> holds agre-app, agred and agre. The app is signed ad hoc (not notarized).
set -eu
bin=$1 out=$2 version=$3
app="$out/agre.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin/agre-app" "$bin/agred" "$bin/agre" "$app/Contents/MacOS/"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleName</key><string>agre</string>
	<key>CFBundleDisplayName</key><string>agre</string>
	<key>CFBundleIdentifier</key><string>io.github.gedex.agre</string>
	<key>CFBundleExecutable</key><string>agre-app</string>
	<key>CFBundlePackageType</key><string>APPL</string>
	<key>CFBundleShortVersionString</key><string>$version</string>
	<key>CFBundleVersion</key><string>$version</string>
	<key>LSMinimumSystemVersion</key><string>13.0</string>
	<key>LSUIElement</key><true/>
	<key>NSHumanReadableCopyright</key><string>0BSD</string>
</dict>
</plist>
PLIST
codesign --force --sign - --timestamp=none "$app/Contents/MacOS/agred" "$app/Contents/MacOS/agre"
codesign --force --sign - --timestamp=none "$app"
echo "$app"
