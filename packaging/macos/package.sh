#!/usr/bin/env bash
# Makes the disk image: package.sh <dir with both programs> <licenses> <version> <image.dmg>
# Signs with the certificate that SIGN_IDENTITY names, or without one.
set -euo pipefail

programs=$1 licenses=$2 version=$3 image=$4
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

app=$work/homepigeon/homepigeon.app
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$programs/homepigeon-app" "$programs/homepigeon" "$app/Contents/MacOS/"
cp "$here/../icons/homepigeon.icns" "$app/Contents/Resources/"
cp "$here/../../LICENSE-MIT" "$here/../../LICENSE-APACHE" "$licenses" "$app/Contents/Resources/"
sed "s/@VERSION@/$version/g" "$here/Info.plist" > "$app/Contents/Info.plist"
plutil -lint -s "$app/Contents/Info.plist"
# Without a certificate, the signature still ties the parts together, and Apple
# silicon runs nothing that has no signature at all. The hardened runtime is
# needed for notarization, and always on so that every build is tested with it.
identity=${SIGN_IDENTITY:--}
sign=(codesign --force --options runtime --sign "$identity")
if [ "$identity" != - ]; then sign+=(--timestamp); fi
"${sign[@]}" --identifier io.github.mosluce.homepigeon.cli "$app/Contents/MacOS/homepigeon"
"${sign[@]}" "$app"
codesign --verify --deep --strict "$app"
ln -s /Applications "$work/homepigeon/Applications"

# Fails now and then while the system looks at the new files.
for attempt in 1 2 3 4 5; do
  if hdiutil create -quiet -ov -fs HFS+ -format UDZO -volname homepigeon \
    -srcfolder "$work/homepigeon" "$image"; then
    if [ "$identity" != - ]; then
      codesign --force --timestamp --sign "$identity" "$image"
    fi
    exit 0
  fi
  sleep "$attempt"
done
echo "the disk image could not be made" >&2
exit 1
