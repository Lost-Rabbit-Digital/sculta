#!/usr/bin/env bash
# Download MakeHuman's files for `photoreal.humans` into a folder (about 420 MB):
#   tools/makehuman/fetch.sh examples/stair_portrait/makehuman
# The meshes, shapes, skins and clothes are in the public domain (CC0). MakeHuman's program,
# which is under the AGPL, is not kept.
set -euo pipefail
dest=${1:?usage: fetch.sh FOLDER}
commit=a8bc2d54
packs=https://files.makehumancommunity.org/asset_packs
mkdir -p "$dest"
# A temporary folder beside the working directory, with a relative path: on Windows (Git for
# Windows) native git and curl do not understand MSYS paths such as /tmp/..., so a mktemp -d
# path breaks the clone and the checkout lands nowhere.
tmp=".mh_fetch.$$"
rm -rf "$tmp"; mkdir -p "$tmp"
trap 'rm -rf "$tmp"' EXIT
git clone --quiet --filter=blob:none --no-checkout https://github.com/makehumancommunity/makehuman.git "$tmp/mh"
git -C "$tmp/mh" sparse-checkout init --no-cone
git -C "$tmp/mh" sparse-checkout set /makehuman/data/3dobjs/ /makehuman/data/targets/ /makehuman/data/rigs/
git -C "$tmp/mh" checkout --quiet "$commit"
for d in 3dobjs targets rigs; do cp -R "$tmp/mh/makehuman/data/$d" "$dest/"; done
curl -fsSL -o "$tmp/assets.zip" "$packs/makehuman_system_assets/makehuman_system_assets_cc0.zip"
unzip -qo "$tmp/assets.zip" -d "$dest"
echo "MakeHuman's files are in $dest"
