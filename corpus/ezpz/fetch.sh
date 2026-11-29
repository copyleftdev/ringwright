#!/bin/sh
# Fetches the constraint problems of Zoo's ezpz solver (MIT) into
# corpus/ezpz/files, at the commit the pinned answers were made from.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
commit="915882cc731da31042ce494c89b10334ee57837a"
mkdir -p "$here/download"
repo="$here/download/ezpz"
if [ ! -d "$repo/.git" ]; then
  git clone -q https://github.com/KittyCAD/ezpz.git "$repo"
fi
git -C "$repo" fetch -q origin
git -C "$repo" checkout -q "$commit"
rm -rf "$here/files"
mkdir -p "$here/files"
cp -r "$repo/test_cases/." "$here/files/"
echo "copied $(find "$here/files" -name problem.md | wc -l) problems into $here/files"
