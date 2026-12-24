#!/usr/bin/env bash
# For GitHub Actions: puts the certificate into a keychain of its own and
# passes SIGN_IDENTITY to the steps that follow.
set -euo pipefail

: "${MACOS_CERTIFICATE:?the .p12 file in base64}" "${MACOS_CERTIFICATE_PASSWORD:?}"
: "${RUNNER_TEMP:?}" "${GITHUB_ENV:?}"
keychain=$RUNNER_TEMP/signing.keychain-db
file=$RUNNER_TEMP/certificate.p12
password=$(openssl rand -hex 24)
trap 'rm -f "$file"' EXIT

(umask 077 && base64 --decode <<< "$MACOS_CERTIFICATE" > "$file")
security create-keychain -p "$password" "$keychain"
security set-keychain-settings -lut 21600 "$keychain"
security unlock-keychain -p "$password" "$keychain"
security import "$file" -k "$keychain" -f pkcs12 -P "$MACOS_CERTIFICATE_PASSWORD" -T /usr/bin/codesign
# Otherwise codesign would ask in a window.
security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$keychain" > /dev/null
security list-keychains -d user -s "$keychain" login.keychain-db

identity=$(security find-identity -v -p codesigning "$keychain" |
  awk '/"Developer ID Application: / { print $2; exit }')
if [ -z "$identity" ]; then
  echo "there is no valid Developer ID Application certificate with its key in the file" >&2
  exit 1
fi
echo "SIGN_IDENTITY=$identity" >> "$GITHUB_ENV"
