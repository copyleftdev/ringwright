#!/bin/sh
# Fetches the NIST PMI STEP file set into corpus/nist/files.
# The archive is checked against a pinned SHA-256 before it is unpacked.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
url="https://www.nist.gov/document/nist-pmi-step-files"
sha256="8fa78429e6d8d9b0d7681d223b6aa9ec98c3772185c55b1a0e3679b21c181911"
mkdir -p "$here/download" "$here/files"
archive="$here/download/nist-pmi-step-files.bin"
if [ ! -f "$archive" ]; then
  curl -sSL -A "corpus-fetch" -o "$archive" "$url"
fi
echo "$sha256  $archive" | sha256sum -c -
unzip -q -o "$archive" -d "$here/files"
echo "unpacked $(find "$here/files" -iname '*.stp' | wc -l) STEP files into $here/files"
