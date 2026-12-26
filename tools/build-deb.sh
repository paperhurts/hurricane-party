#!/bin/sh
# build-deb.sh: pack a finished Linux build into the download, a .deb (D239).
# The release-exe workflow runs it. By hand, after a release build of the
# player and of the companion on this machine:
#
#   tools/fetch-sidecars.sh
#   pnpm tauri build --no-bundle -- --locked
#   cargo rustc --release --locked --manifest-path crates/hp-companion/Cargo.toml -- --cap-lints warn
#   tools/build-deb.sh [version] [out.deb]
#
# Not Tauri's own .deb. That puts the player and every sidecar in /usr/bin,
# where Ubuntu's ffmpeg and yt-dlp packages have files of the same names, and
# dpkg refuses to install a file that another package owns. Here all of it is
# in one folder of the player's own, laid out as the Windows zip is, because
# the player looks for its sidecars and companions beside itself. /usr/bin
# gets one small script.
#
# It needs dpkg-dev, for the libraries the player was linked with. The package
# asks for those at the versions this machine built against, so build on the
# oldest Ubuntu it should install on.
set -eu
umask 022

root=$(cd "$(dirname "$0")/.." && pwd)
version=${1:-$(sed -n 's/^  "version": "\(.*\)",$/\1/p' "$root/package.json")}
out=${2:-"$root/src-tauri/target/release/hurricane-party-linux.deb"}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
pkg="$work/pkg"
home=/usr/lib/hurricane-party
lib="$pkg$home"
mkdir -p "$pkg/DEBIAN" "$pkg/usr/bin" "$pkg/usr/share/applications" \
  "$pkg/usr/share/doc/hurricane-party" "$lib/companions" "$lib/licenses"

# The programs. Never stripped: yt-dlp's executable carries its Python after
# the end of the program proper, and strip would cut it off.
install -m 755 "$root/src-tauri/target/release/hurricane-party" "$lib/"
install -m 755 "$root/crates/hp-companion/target/release/hp-companion" "$lib/"
for name in yt-dlp ffmpeg deno; do
  install -m 755 "$root/src-tauri/binaries/$name-x86_64-unknown-linux-gnu" "$lib/$name"
done

# The sidecars' licences go with them (D133), and the companions that ship
# (packs.rs SHIPPED, D164), by name, as release-exe copies them for Windows.
cp "$root"/licenses/* "$lib/licenses/"
for name in captain wee-man senor-bones; do
  cp -r "$root/skins/companions/$name" "$lib/companions/"
done
chmod -R u=rwX,go=rX "$lib/licenses" "$lib/companions"

# Its windows place themselves, and a Wayland program may not (D181).
cat > "$pkg/usr/bin/hurricane-party" <<EOF
#!/bin/sh
# An X11 program, through XWayland on a Wayland desktop: its windows place
# themselves so that they can snap together, which Wayland does not allow.
export GDK_BACKEND=x11
exec $home/hurricane-party "\$@"
EOF
chmod 755 "$pkg/usr/bin/hurricane-party"

# The app grid's entry, and the dock's: GNOME finds a window's icon by its
# WM_CLASS (#268). The same words as tools/desktop-entry.sh, which writes one
# for a build in a checkout.
cat > "$pkg/usr/share/applications/hurricane-party.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=hurricane-party
Comment=Offline media library and player
Exec=hurricane-party
Icon=hurricane-party
Terminal=false
Categories=AudioVideo;Audio;Video;Player;
StartupWMClass=hurricane-party
EOF
icon() {
  install -D -m 644 "$root/src-tauri/icons/$1" \
    "$pkg/usr/share/icons/hicolor/$2/apps/hurricane-party.png"
}
icon 32x32.png 32x32
icon 64x64.png 64x64
icon 128x128.png 128x128
icon 128x128@2x.png 256x256
icon icon.png 512x512

{
  echo "hurricane-party: https://github.com/paperhurts/hurricane-party"
  echo
  cat "$root/LICENSE"
  echo
  echo "yt-dlp, ffmpeg and deno, in $home, are separate programs under"
  echo "licences of their own. Those, and where the source of each is, are in"
  echo "$home/licenses; start with THIRD-PARTY-NOTICES.md."
} > "$pkg/usr/share/doc/hurricane-party/copyright"
chmod 644 "$pkg/usr/share/doc/hurricane-party/copyright" \
  "$pkg/usr/share/applications/hurricane-party.desktop"

# What our own two programs were linked with, each at the version they need,
# glibc's included, so a system that is too old is told so by apt rather than
# by a player that will not start. Not the sidecars: their publishers build
# them for any Linux, and ffmpeg has a piece of glibc's insides in it, for
# which this asks for the one glibc of this machine and no newer.
mkdir -p "$work/shlibs/debian"
printf 'Source: hurricane-party\n\nPackage: hurricane-party\nArchitecture: amd64\n' \
  > "$work/shlibs/debian/control"
linked=$(cd "$work/shlibs" && dpkg-shlibdeps -O -e"$lib/hurricane-party" -e"$lib/hp-companion" \
  | sed -n 's/^shlibs:Depends=//p')
[ -n "$linked" ] || { echo "dpkg-shlibdeps named no libraries" >&2; exit 1; }

# What they look for only once they run, which nothing above can see.
#   WebKitGTK plays through GStreamer, whose decoders are packages of their
#   own. A download is the best picture there is (H.264, VP9 or AV1, with AAC
#   or Opus), so: good has VP9 and MP3, and the way to the speakers, bad has
#   AV1 and the H.264 parser, libav has H.264 and AAC.
#   The library's tray icon is appindicator's (D87), Open folder is xdg-open,
#   the radar checks its site's certificate against ca-certificates, and
#   yt-dlp needs zlib.
found="gstreamer1.0-plugins-base, gstreamer1.0-plugins-good, gstreamer1.0-plugins-bad"
found="$found, gstreamer1.0-libav"
found="$found, libayatana-appindicator3-1, xdg-utils, ca-certificates, zlib1g"

# Maintainer is meant to be an email address. The repo is public and holds
# none, and nothing reads the field but a person. XWayland is recommended and
# not required: apt puts it in all the same, and an X11 desktop has no use for
# it.
cat > "$pkg/DEBIAN/control" <<EOF
Package: hurricane-party
Version: $version
Architecture: amd64
Maintainer: paperhurts (https://github.com/paperhurts/hurricane-party/issues)
Installed-Size: $(du -sk --apparent-size "$pkg/usr" | cut -f1)
Depends: $linked, $found
Recommends: xwayland
Section: sound
Priority: optional
Homepage: https://hurricane-party.paperhurts.dev
Description: Offline media library and player
 Save YouTube playlists, videos and MP3s to disk, and play them when the
 internet is down. Small skinnable windows that snap to each other, in the
 manner of Winamp. yt-dlp, ffmpeg and deno come with it, in a folder of its
 own, and leave any other copies on the system alone.
EOF
(cd "$pkg" && find usr -type f -exec md5sum {} + | sort -k 2 > DEBIAN/md5sums)

mkdir -p "$(dirname "$out")"
dpkg-deb --root-owner-group -Zxz --build "$pkg" "$out"
dpkg-deb --info "$out"
ls -lh "$out"
