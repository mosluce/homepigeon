#!/usr/bin/env bash
# Prints the text of a release: packaging/release-notes.md, with the version's
# section of CHANGELOG.md in place of the line `{{changes}}`.
# Fails if the changelog says nothing about the version.
# Links to files get the address of the tag, since a release has no files.
set -euo pipefail

version=${1:?usage: release-notes.sh VERSION}
cd "$(dirname "$0")/.."

changes=$(awk -v version="$version" '
  /^## / { inside = ($2 == version); next }
  inside
' CHANGELOG.md)
if [ -z "${changes//[[:space:]]/}" ]; then
  echo "CHANGELOG.md has no section for $version" >&2
  exit 1
fi
changes=$(sed "s#](docs/#](https://github.com/mosluce/homepigeon/blob/v$version/docs/#g" <<< "$changes")

while IFS= read -r line || [ -n "$line" ]; do
  if [ "$line" = '{{changes}}' ]; then
    printf '## %s 的變更\n%s\n' "$version" "$changes"
  else
    printf '%s\n' "$line"
  fi
done < packaging/release-notes.md
