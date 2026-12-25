#!/bin/sh
# Builds Ponte.app and a zip of it in the macos folder of Cargo's target folder, for the kind of Mac
# this runs on.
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

# Ask the build where it put the programs. A setting in a variable or in a config file of Cargo can
# move them, and an older build may be left where they usually are.
messages=$(mktemp)
trap 'rm -f "$messages"' EXIT
cargo build --release --locked -p ponte-app -p ponte-cli --message-format=json-render-diagnostics > "$messages"
program() {
    sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' "$messages" | grep "/$1\$"
}
cli=$(program ponte)
window=$(program ponte-app)

target=$(cargo metadata --format-version 1 --no-deps --locked |
    sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
out=$target/macos
app=$out/Ponte.app

# Ask the program that goes into the app. macOS takes numbers only, so 1.2.0-beta.1 is 1.2.0.
full=$("$cli" --version | sed -n 's/^ponte //p')
version=${full%%[-+]*}
if ! printf '%s\n' "$version" | grep -Eqx '[0-9]+(\.[0-9]+){0,2}'; then
    echo "no usable version in: $full" >&2
    exit 1
fi

rm -rf "$app" "$out/Ponte.iconset" "$out/Ponte.zip"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$out/Ponte.iconset"
cp "$window" "$cli" "$app/Contents/MacOS/"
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
