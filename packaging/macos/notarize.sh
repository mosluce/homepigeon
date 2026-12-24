#!/usr/bin/env bash
# Has Apple check the signed image, and attaches the result: notarize.sh <image.dmg>
set -euo pipefail

image=$1
: "${NOTARY_KEY:?the text of the .p8 file}" "${NOTARY_KEY_ID:?}" "${NOTARY_ISSUER_ID:?}"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
(umask 077 && printf '%s\n' "$NOTARY_KEY" > "$work/key.p8")
account=(--key "$work/key.p8" --key-id "$NOTARY_KEY_ID" --issuer "$NOTARY_ISSUER_ID")

# The status is read from the answer, not from the exit code, so that the
# reasons can be shown.
xcrun notarytool submit "$image" "${account[@]}" --wait --timeout 20m \
  --output-format json > "$work/answer.json" || true
cat "$work/answer.json"
if [ "$(jq -r .status "$work/answer.json")" != Accepted ]; then
  id=$(jq -r '.id // empty' "$work/answer.json")
  if [ -n "$id" ]; then xcrun notarytool log "$id" "${account[@]}" >&2 || true; fi
  echo "the image was not notarized" >&2
  exit 1
fi
xcrun stapler staple "$image"
