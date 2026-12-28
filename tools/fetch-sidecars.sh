#!/bin/sh
# fetch-sidecars.sh: populate src-tauri/binaries/ for Tauri's externalBin, on
# Linux and on a Mac. The counterpart of fetch-sidecars.ps1 (D184): the same
# three sidecars, the same pins, from the same sidecars releases (a Mac has its
# own of both, further down), each archive and each program checked against its
# SHA-256. Bump both scripts together; the steps are at the top of
# fetch-sidecars.ps1.
#
#   yt-dlp  the official standalone executable, yt-dlp_linux (D47); on a Mac
#           the official folder build, made smaller here (D262)
#   deno    the JS runtime yt-dlp's EJS challenges need (D46)
#   ffmpeg  yt-dlp's own build, linux64 GPL (D133); on a Mac Jellyfin's, since
#           yt-dlp makes none (D262)
#
# Tauri resolves externalBin by appending the target triple, so each file is
# named <tool>-x86_64-unknown-linux-gnu or <tool>-aarch64-apple-darwin. The
# folder is yt-dlp_macos, and tauri.macos.conf.json puts it in the app.
# binaries/ is gitignored.
#
# Usage: tools/fetch-sidecars.sh [--force]
set -eu

MIRROR=https://github.com/paperhurts/hurricane-party/releases/download/sidecars-2026-12
FFMPEG_MIRROR=https://github.com/paperhurts/hurricane-party/releases/download/sidecars-2026-10
triple=x86_64-unknown-linux-gnu
YTDLP_SHA=57fb976d662123be366065e364f0f4a8924007c2988c7b1ca3b309201333cc7a
DENO_ZIP=deno-x86_64-unknown-linux-gnu.zip
DENO_ZIP_SHA=8ce63c0f2940d01c56d01c24669876398f2308ace98791f0648e882e09cb2b63
DENO_SHA=33a65bff89cc744cdd766078f37b5076e0b1f3b1b3b0c18d1ef1c0025c0638c2
FFMPEG_TAR=ffmpeg-N-127083-g65a3870462-linux64-gpl.tar.xz
FFMPEG_TAR_SHA=e9c007fa3c41a3dd20539c9cdab42b81ae48836672f6c2a1749b92076f76d645
FFMPEG_SHA=8ebf553fe2f604c2fef17c8681eb477de22bb523eca415f83cb64878061b1189

mac=
if [ "$(uname -s)" = Darwin ]; then
    if [ "$(uname -m)" != arm64 ]; then
        echo "the Mac sidecars are for Apple silicon only" >&2
        exit 1
    fi
    mac=yes
    MIRROR=https://github.com/paperhurts/hurricane-party/releases/download/sidecars-2026-12-mac
    FFMPEG_MIRROR=$MIRROR
    triple=aarch64-apple-darwin
    YTDLP_ZIP=yt-dlp_macos.zip
    YTDLP_ZIP_SHA=29148ce37b511c90c7df1972b0c42746b20eef22dfc307224a1364ca3b5e1991
    YTDLP_FOLDER_SHA=beabe119c1eb417e3310aca6b8542eef067e57836931dfa647ff74de1c5e310f
    DENO_ZIP=deno-aarch64-apple-darwin.zip
    DENO_ZIP_SHA=ca251cc3a3e5372d6e3e45fe897f618b85b810996d23397d5c07c2581e7d0b85
    DENO_SHA=90b73e204e819c4acdc3ee8be3cbff1730c42a64789dbd0914b6f92523d81c4d
    FFMPEG_TAR=jellyfin-ffmpeg_8.1.3-2_portable_macarm64-gpl.tar.xz
    FFMPEG_TAR_SHA=d898cc819e7c4e9219d6410ddbdaada0838f14bec6ff89e283639915394cb43f
    FFMPEG_SHA=e953803964c1281b3821aedca2fb0e486c61aef107f950d3ffc24f632d994677
fi

root=$(cd "$(dirname "$0")/.." && pwd)
bin="$root/src-tauri/binaries"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
force=${1:-}
mkdir -p "$bin"

# A Mac has shasum, and sha256sum only from macOS 15 on.
sums() { if [ "$mac" ]; then shasum -a 256 "$@"; else sha256sum "$@"; fi; }
sha() { sums "$1" | cut -d' ' -f1; }

# One hash for a whole folder: every file's own, and where every link leads.
sha_folder() {
    (
        cd "$1"
        {
            find . -type f -exec shasum -a 256 {} +
            find . -type l -exec /usr/bin/stat -f '%Y  %N' {} +
        } | LC_ALL=C sort | shasum -a 256 | cut -d' ' -f1
    )
}

# Succeeds when the sidecar needs fetching: absent, or not that exact file.
need() {
    dest="$bin/$1-$triple"
    if [ -f "$dest" ] && [ "$force" != "--force" ]; then
        if [ "$(sha "$dest")" = "$2" ]; then
            echo "  $1 already present, skipping (--force to refetch)"
            return 1
        fi
        echo "  $1 present but not the pinned build, fetching it"
    fi
    return 0
}

# A download that is not the pinned file is refused, not shipped.
fetch() {
    curl -fsSL -o "$tmp/$1" "${3:-$MIRROR}/$1"
    got=$(sha "$tmp/$1")
    if [ "$got" != "$2" ]; then
        echo "$1: the download's SHA-256 is $got, not the pinned $2" >&2
        exit 1
    fi
}

# Put a program in place, checked against its own pin once it is out.
install_pinned() {
    if [ "$(sha "$1")" != "$3" ]; then
        echo "$2: the program in the pinned archive is not the pinned program" >&2
        exit 1
    fi
    install -m 755 "$1" "$bin/$2-$triple"
}

# Succeeds when yt-dlp's folder needs making, as `need` does for a file.
need_folder() {
    if [ -d "$bin/yt-dlp_macos" ] && [ "$force" != "--force" ]; then
        if [ "$(sha_folder "$bin/yt-dlp_macos")" = "$YTDLP_FOLDER_SHA" ]; then
            echo "  yt-dlp already present, skipping (--force to refetch)"
            return 1
        fi
        echo "  yt-dlp present but not the pinned build, fetching it"
    fi
    return 0
}

# yt-dlp's folder build carries code for both kinds of Mac, and its zip has no
# links, so the 16 MB of Python in it are there four times over. The links are
# put back and the Intel half is cut out: 47 MB of 130 are left. Cutting keeps
# each file's own signature, which macOS asks for before it runs any of them.
slim_ytdlp() {
    lib="$1/_internal"
    fw="$lib/Python.framework"
    v=$(ls "$fw/Versions" | grep -v Current)
    for copy in "$lib/Python" "$fw/Python" "$fw/Versions/Current/Python"; do
        cmp "$copy" "$fw/Versions/$v/Python"
    done
    for copy in "$fw/Resources" "$fw/Versions/Current/Resources"; do
        diff -r "$copy" "$fw/Versions/$v/Resources"
    done
    rm -r "$lib/Python" "$fw/Python" "$fw/Resources" "$fw/Versions/Current"
    ln -s "$v" "$fw/Versions/Current"
    ln -s Versions/Current/Python "$fw/Python"
    ln -s Versions/Current/Resources "$fw/Resources"
    ln -s "Python.framework/Versions/$v/Python" "$lib/Python"
    find "$1" -type f | while IFS= read -r f; do
        case $(lipo -archs "$f" 2>/dev/null || true) in
        *x86_64*)
            lipo "$f" -thin arm64 -output "$tmp/thin"
            chmod "$(/usr/bin/stat -f %Lp "$f")" "$tmp/thin"
            mv "$tmp/thin" "$f"
            ;;
        esac
    done
}

if [ "$mac" ]; then
    if need_folder; then
        # When the developer tools are what is missing, their own words say so
        # here, and not a folder that came out wrong.
        lipo -archs /bin/ls >/dev/null
        echo "fetching yt-dlp"
        fetch "$YTDLP_ZIP" "$YTDLP_ZIP_SHA"
        ditto -x -k "$tmp/$YTDLP_ZIP" "$tmp/yt-dlp_macos"
        slim_ytdlp "$tmp/yt-dlp_macos"
        got=$(sha_folder "$tmp/yt-dlp_macos")
        if [ "$got" != "$YTDLP_FOLDER_SHA" ]; then
            echo "yt-dlp: the folder made from the pinned zip is $got, not the pinned folder" >&2
            exit 1
        fi
        # macOS looks through each library the first time it is loaded, some
        # eight seconds for these, and remembers it through a move. So here
        # and not at the first download.
        "$tmp/yt-dlp_macos/yt-dlp_macos" --version
        # Moved, never copied over: macOS ends a program whose file changes
        # under the signature it knows.
        rm -rf "$bin/yt-dlp_macos"
        mv "$tmp/yt-dlp_macos" "$bin/yt-dlp_macos"
    fi
elif need yt-dlp "$YTDLP_SHA"; then
    echo "fetching yt-dlp"
    fetch yt-dlp_linux "$YTDLP_SHA"
    install_pinned "$tmp/yt-dlp_linux" yt-dlp "$YTDLP_SHA"
fi

if need deno "$DENO_SHA"; then
    echo "fetching deno"
    fetch "$DENO_ZIP" "$DENO_ZIP_SHA"
    # unzip is not on every machine; Python is, for gsettings and friends.
    python3 -c 'import sys, zipfile; zipfile.ZipFile(sys.argv[1]).extract("deno", sys.argv[2])' \
        "$tmp/$DENO_ZIP" "$tmp/deno-x"
    install_pinned "$tmp/deno-x/deno" deno "$DENO_SHA"
fi

if need ffmpeg "$FFMPEG_SHA"; then
    echo "fetching ffmpeg (D133: yt-dlp's build, ~150 MB; D262: Jellyfin's, 33 MB)"
    fetch "$FFMPEG_TAR" "$FFMPEG_TAR_SHA" "$FFMPEG_MIRROR"
    mkdir -p "$tmp/ffmpeg-x"
    if [ "$mac" ]; then
        tar -xJf "$tmp/$FFMPEG_TAR" -C "$tmp/ffmpeg-x" ffmpeg
    else
        tar -xJf "$tmp/$FFMPEG_TAR" -C "$tmp/ffmpeg-x" --wildcards '*/bin/ffmpeg'
    fi
    install_pinned "$(find "$tmp/ffmpeg-x" -name ffmpeg -type f | head -1)" ffmpeg "$FFMPEG_SHA"
fi

# A dev build runs its sidecars from target/debug (and a local release build
# from target/release), copied there by Tauri's build script, which does not
# run again just because a file in binaries/ changed (#18). Refresh any copy
# that is already there, so the next launch runs the pin.
for flavour in debug release; do
    for name in yt-dlp deno ffmpeg; do
        built="$root/src-tauri/target/$flavour/$name"
        pinned="$bin/$name-$triple"
        if [ -f "$built" ] && [ -f "$pinned" ] && [ "$(sha "$built")" != "$(sha "$pinned")" ]; then
            install -m 755 "$pinned" "$built"
            echo "  refreshed target/$flavour/$name"
        fi
    done
done

echo
echo "src-tauri/binaries/:"
ls -lh "$bin" | awk 'NR > 1 { print "  " $NF "  " $5 }'
