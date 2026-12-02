#!/bin/sh
# Builds a release of the app and packs it, with the simplewallet it runs, into dist/.
# Usage: ./package.sh [simplewallet]
# Without an argument it downloads Zano's own build of simplewallet for this system, in the version pinned
# below, and refuses it unless its checksum is the one from Zano's release notes. On Windows, run it in Git Bash.
# shortcut: knows Linux x86_64, macOS arm64 and Windows x86_64. On any other system pass a simplewallet yourself.
set -eu
cd "$(dirname "$0")"

# Bump the version together with the three checksums, from https://github.com/hyle-team/zano/releases
zano='v2.2.3.609[2ae520c]'
build='' exe=''
case "$(uname -s)-$(uname -m)" in
    Linux-x86_64) build=linux-x64 pack=tar.bz2 sum=6842b1deccfec1a7e8b4c33b50247686454345134c4a1df52b1b1ab212598021 ;;
    Darwin-arm64) build=macos-arm64 pack=tar.bz2 sum=261b870288d56ab003eff87b3624fbcc9b0a326e39e97d6cce733177e11e2611 ;;
    MINGW*-x86_64 | MSYS*-x86_64)
        build=win-x64 pack=zip sum=449caa4c21e4c24d3749374ee56ea06ea2e646861af38268738c3019bcea692c exe=.exe ;;
esac

sha256() {
    if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1
}

simplewallet=${1:-}
if [ -z "$simplewallet" ]; then
    [ -n "$build" ] || { echo "no pinned simplewallet for this system: pass the one from a Zano release" >&2; exit 1; }
    archive=target/zano/$build.$pack
    mkdir -p target/zano
    # Kept between runs; a version bump changes the checksum and so fetches it again.
    [ -f "$archive" ] && [ "$(sha256 "$archive")" = "$sum" ] ||
        curl -fsSLg -o "$archive" "https://build.zano.org/builds/zano-$build-cli-release-$zano.$pack"
    [ "$(sha256 "$archive")" = "$sum" ] || { echo "$archive does not have the pinned checksum" >&2; exit 1; }
    rm -rf "target/zano/$build"
    mkdir "target/zano/$build"
    # Both leave the file directly in the folder, whatever the archive calls its own top folder.
    if [ "$pack" = zip ]; then
        unzip -q -j "$archive" '*/simplewallet.exe' -d "target/zano/$build"
    else
        tar -xjf "$archive" -C "target/zano/$build" --strip-components=1
    fi
    simplewallet=target/zano/$build/simplewallet$exe
fi
[ -f "$simplewallet" ] || { echo "no simplewallet at $simplewallet" >&2; exit 1; }

cargo build --release
version=$(cargo pkgid | sed 's/.*[#@]//')
name=mmnode-$version-${build:-$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)}
rm -rf "dist/$name"
mkdir -p "dist/$name"
cp "target/release/mmnode$exe" README.md "dist/$name/"
cp "$simplewallet" "dist/$name/simplewallet$exe"
if [ -n "$exe" ]; then
    packed=dist/$name.zip
    powershell -NoProfile -Command "Compress-Archive -Force -Path dist/$name -DestinationPath $packed"
else
    packed=dist/$name.tar.gz
    tar -C dist -czf "$packed" "$name"
fi
rm -r "dist/$name"
echo "$packed"
