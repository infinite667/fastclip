#!/bin/sh
# Publishes the installer in dist/. FastClip fetches it from the commit that added it, so the file
# and its checksum always belong together. Run build.sh first.
set -e
cd "$(dirname "$0")"
[ -n "$1" ] || { echo "Say what's new, in one line."; exit 1; }
v=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
cp "dist/FastClip Setup.exe" download/FastClip-Setup.exe
git add download/FastClip-Setup.exe
git commit -qm "Add the $v installer" ${TRAILERS:+-m "$TRAILERS"}
printf 'version=%s\ncommit=%s\nsha256=%s\nnews=%s\n' "$v" "$(git rev-parse HEAD)" \
  "$(sha256sum download/FastClip-Setup.exe | cut -d' ' -f1)" "$1" > download/latest.txt
git add download/latest.txt
git commit -qm "Announce $v" ${TRAILERS:+-m "$TRAILERS"}
git push origin HEAD:main

# The same file on the releases page, for people who look there. An update doesn't depend on it.
if command -v gh >/dev/null; then
  gh release create "v$v" "download/FastClip-Setup.exe" --target "$(git rev-parse HEAD)" --title "FastClip $v" --notes "$1" ||
    echo "The update is out, but the releases page couldn't be made. Try that again by hand."
fi
