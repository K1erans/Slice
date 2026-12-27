#!/bin/bash
# Sign the packaged Slice.app with Developer ID, notarize it and build Slice.dmg.
# Usage: release.sh <folder holding the build's Slice.zip>. Leaves Slice.dmg and the signed
# Slice.zip in <folder>/release. Runs no project code, only Apple's tools.
set -euo pipefail
: "${APPLE_CERTIFICATE_P12:?}" "${APPLE_CERTIFICATE_PASSWORD:?}"
: "${APPLE_API_KEY_P8:?}" "${APPLE_API_KEY_ID:?}" "${APPLE_API_ISSUER_ID:?}"
team=LM9GGH782W
identity="Developer ID Application"
cd "$1"
secrets=$(mktemp -d)
keychain="$secrets/release.keychain-db"
cleanup() {
    security delete-keychain "$keychain" 2>/dev/null || true
    rm -rf "$secrets"
}
trap cleanup EXIT

# A throwaway keychain that only codesign may use without a prompt.
password=$(openssl rand -hex 32)
security create-keychain -p "$password" "$keychain"
security set-keychain-settings -lut 3600 "$keychain"
security unlock-keychain -p "$password" "$keychain"
base64 --decode <<< "$APPLE_CERTIFICATE_P12" > "$secrets/certificate.p12"
security import "$secrets/certificate.p12" -k "$keychain" -f pkcs12 \
    -P "$APPLE_CERTIFICATE_PASSWORD" -T /usr/bin/codesign >/dev/null
security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$keychain" >/dev/null
security list-keychains -d user -s "$keychain" login.keychain-db
printf '%s\n' "$APPLE_API_KEY_P8" > "$secrets/key.p8"

mkdir release release/dmg
/usr/bin/unzip -q Slice.zip -d release/dmg
app=release/dmg/Slice.app
codesign --force --sign "$identity" --keychain "$keychain" --options runtime --timestamp "$app"
# The same requirement the updater checks (DEVELOPER_ID in src/updates/install.rs).
codesign --verify --deep --strict --verbose=2 \
    "-R=anchor apple generic and identifier \"io.github.K1erans.Slice\" and certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"$team\"" \
    "$app"
# The updater accepts only the bundle's known files, so the app inside carries no stapled ticket.
# Apple's ticket for the disk image covers it, and macOS can also look it up online.
(cd release/dmg && /usr/bin/zip -q -r -X ../Slice.zip Slice.app)
ln -s /Applications release/dmg/Applications
hdiutil create -quiet -volname Slice -srcfolder release/dmg -fs HFS+ -format UDZO release/Slice.dmg
codesign --sign "$identity" --keychain "$keychain" --timestamp release/Slice.dmg

notary=(--key "$secrets/key.p8" --key-id "$APPLE_API_KEY_ID" --issuer "$APPLE_API_ISSUER_ID")
result=$(xcrun notarytool submit release/Slice.dmg "${notary[@]}" --wait --timeout 30m --output-format json) || true
echo "$result"
status=$(plutil -extract status raw -o - - <<< "$result" || true)
if [[ $status != Accepted ]]; then
    id=$(plutil -extract id raw -o - - <<< "$result") && xcrun notarytool log "$id" "${notary[@]}" || true
    echo "Apple did not accept this build." >&2
    exit 1
fi
xcrun stapler staple release/Slice.dmg
xcrun stapler validate release/Slice.dmg
spctl --assess --type open --context context:primary-signature --verbose=2 release/Slice.dmg
spctl --assess --type execute --verbose=2 "$app"
rm -rf release/dmg
