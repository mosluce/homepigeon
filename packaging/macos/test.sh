#!/usr/bin/env bash
# Installs from the image the way a user does, and uses it: test.sh <image.dmg> <version>
# Leaves /Applications and the user's data alone. With SIGN_IDENTITY set, the
# system must also accept the image and the app as notarized.
set -euo pipefail

image=$1 version=$2
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
mount=$work/mount
app=$work/homepigeon.app
data=$work/data
program=$app/Contents/MacOS/homepigeon
cleanup() {
  "$program" --data-dir "$data" stop > /dev/null 2>&1 || true
  hdiutil detach -quiet -force "$mount" 2> /dev/null || true
}
trap cleanup EXIT

hdiutil attach -quiet -nobrowse -readonly -mountpoint "$mount" "$image"
[ "$(readlink "$mount/Applications")" = /Applications ]
cp -R "$mount/homepigeon.app" "$app"
hdiutil detach -quiet "$mount"
codesign --verify --deep --strict "$app"
if [ -n "${SIGN_IDENTITY:-}" ]; then
  xcrun stapler validate "$image"
  spctl --assess --verbose --type open --context context:primary-signature "$image"
  spctl --assess --verbose --type execute "$app"
fi
"$here/../../scripts/smoke.sh" "$program" "$version"

open -n "$app" --args --data-dir "$data" --at-sign-in
for _ in $(seq 60); do
  [ -f "$data/console.json" ] && break
  sleep 0.5
done
link=$("$program" --data-dir "$data" open --print)
[[ $link == *"/login?link="* ]]
pgrep -f "$app/Contents/MacOS/homepigeon-app" > /dev/null
"$program" --data-dir "$data" stop
for _ in $(seq 40); do
  pgrep -f "$app/Contents/MacOS/homepigeon-app" > /dev/null || { echo "ok: $image"; exit 0; }
  sleep 0.5
done
echo "the app did not end" >&2
exit 1
