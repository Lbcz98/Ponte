#!/bin/sh
# Builds target/macos/Ponte.app and a zip of it, for the kind of Mac this runs on.
#
# Without settings the app is signed for this Mac only. To give it to others without a warning:
#   PONTE_SIGN_IDENTITY    "Developer ID Application: ..." from an Apple Developer account
#   PONTE_NOTARY_PROFILE   the name of a profile made with `xcrun notarytool store-credentials`
set -eu
cd "$(dirname "$0")/../.."

identity=${PONTE_SIGN_IDENTITY:-}
profile=${PONTE_NOTARY_PROFILE:-}
if [ -n "$profile" ] && [ -z "$identity" ]; then
    echo "PONTE_NOTARY_PROFILE needs PONTE_SIGN_IDENTITY" >&2
    exit 1
fi

out=target/macos
app=$out/Ponte.app
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)

cargo build --release --locked -p ponte-app -p ponte-cli

rm -rf "$app" "$out/Ponte.iconset" "$out/Ponte.zip"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$out/Ponte.iconset"
cp target/release/ponte-app target/release/ponte "$app/Contents/MacOS/"
sed "s/@VERSION@/$version/" packaging/macos/Info.plist > "$app/Contents/Info.plist"
plutil -lint -s "$app/Contents/Info.plist"

for size in 16 32 128 256 512; do
    double=$((size * 2))
    sips -z $size $size crates/ponte-app/assets/icon.png \
        --out "$out/Ponte.iconset/icon_${size}x${size}.png" > /dev/null
    sips -z $double $double crates/ponte-app/assets/icon.png \
        --out "$out/Ponte.iconset/icon_${size}x${size}@2x.png" > /dev/null
done
iconutil -c icns -o "$app/Contents/Resources/Ponte.icns" "$out/Ponte.iconset"
rm -rf "$out/Ponte.iconset"

# From the inside out: the signature of the app covers the programs in it.
for part in "$app/Contents/MacOS/ponte" "$app"; do
    if [ -n "$identity" ]; then
        codesign --force --options runtime --timestamp --sign "$identity" "$part"
    else
        codesign --force --sign - "$part"
    fi
done
codesign --verify --strict --deep "$app"

ditto -c -k --keepParent "$app" "$out/Ponte.zip"
if [ -n "$profile" ]; then
    xcrun notarytool submit "$out/Ponte.zip" --keychain-profile "$profile" --wait
    xcrun stapler staple "$app"
    rm "$out/Ponte.zip"
    ditto -c -k --keepParent "$app" "$out/Ponte.zip"
fi
echo "$app $version"
