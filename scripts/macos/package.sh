#!/bin/bash
# Run in the project root after a locked release build on an Apple Silicon Mac.
set -euo pipefail
[[ $MILA_BUILD_NUMBER =~ ^[1-9][0-9]*$ && $MILA_BUILD_SHA =~ ^[0-9a-f]{40}$ ]]
[[ $(uname -m) == arm64 && $MACOSX_DEPLOYMENT_TARGET == 14.0 ]]
dest="$PWD/target/mac-package"
contents="$dest/Slice.app/Contents"
mkdir "$dest"
mkdir -p "$contents/MacOS" "$contents/Resources" "$dest/Mila.iconset"
# Older updaters require the original executable, icon and commit key.
install -m 755 target/release/slice "$contents/MacOS/mila"
for size in 16 32 128 256 512; do
    for scale in 1 2; do
        suffix=""
        if [[ $scale == 2 ]]; then suffix="@2x"; fi
        pixels=$((size * scale))
        sips -z "$pixels" "$pixels" assets/icons/red.mila.Mila.png \
            --out "$dest/Mila.iconset/icon_${size}x${size}$suffix.png" >/dev/null
    done
done
iconutil -c icns "$dest/Mila.iconset" -o "$contents/Resources/Mila.icns"
version=$(awk -F '"' '/^version = / { print $2; exit }' Cargo.toml)
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
cat > "$contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>red.mila.Mila</string>
<key>CFBundleName</key><string>Slice</string>
<key>CFBundleDisplayName</key><string>Slice</string>
<key>CFBundleExecutable</key><string>mila</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleIconFile</key><string>Mila.icns</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>CFBundleVersion</key><string>$MILA_BUILD_NUMBER</string>
<key>MilaCommit</key><string>$MILA_BUILD_SHA</string>
<key>LSMinimumSystemVersion</key><string>$MACOSX_DEPLOYMENT_TARGET</string>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
cd "$dest"
plutil -lint Slice.app/Contents/Info.plist
lipo Slice.app/Contents/MacOS/mila -verify_arch arm64
codesign --force --sign - --timestamp=none Slice.app
codesign --verify --strict --deep --verbose=2 Slice.app
/usr/bin/zip -q -r -X Slice.zip Slice.app
# Mirror the single-file GitHub Actions wrapper for the installer test.
/usr/bin/zip -q -0 -X artifact.zip Slice.zip
# Existing installations request Mila.zip and validate its exact bundle paths.
ditto Slice.app Mila.app
/usr/bin/zip -q -r -X Mila.zip Mila.app
