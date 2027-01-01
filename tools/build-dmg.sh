#!/bin/sh
# build-dmg.sh: build the Mac download, a .dmg (D285, D286), on a Mac with
# Apple silicon. It fetches the pinned sidecars and builds the player and the
# companion itself, so all it needs is the repo and the tools the README names.
#
#   tools/build-dmg.sh                       for trying, here and in the mac-dmg workflow
#   tools/build-dmg.sh --sign TEAM NOTARY    the one people get, signed and seen by Apple
#   tools/build-dmg.sh --resume TEAM NOTARY  go on with that one, when Apple took too long
#
# TEAM is the Apple team's ten characters, whose "Developer ID Application"
# certificate is in this Mac's keychain. NOTARY is the name its sign-in was put
# by under, once, by hand:
#
#   xcrun notarytool store-credentials NOTARY --team-id TEAM
#
# Neither goes in the repo. Keep the Mac unlocked: macOS lets nobody read that
# sign-in while the screen is locked. What comes out is in
# src-tauri/target/release, in dmg for trying and in dmg-signed for people: a
# build for trying leaves alone what is waiting for Apple. Then
# tools/test-dmg.py, with the path of the file.
#
# A release's is built from its tag, which need not be pushed yet, so a fault is
# found before anyone has that version. Only the upload waits for release-exe.
# If Apple takes days, the tag goes out without it (D285).
#
#   git switch --detach TAG, then --sign as above
#   python3 tools/test-dmg.py src-tauri/target/release/dmg-signed/hurricane-party-mac.dmg
#   gh release upload TAG src-tauri/target/release/dmg-signed/hurricane-party-mac.dmg
#   gh workflow run pages.yml     the download page then links to it (D287)
#
# Not Tauri's own .dmg, and not its signing. That signs deno over, without the
# right to make code as it runs, and deno then dies at its start; it leaves
# yt-dlp's hundred libraries as they are, which Apple refuses; and it does not
# have the .dmg itself seen. So nothing is signed until all of it is in place,
# and then from the inside out.
set -eu
umask 022

root=$(cd "$(dirname "$0")/.." && pwd)
usage() { sed -n 's/^#   \(tools.*\)/\1/p' "$0" >&2; exit 2; }
case "${1:-}$#" in
0) how=try ;;
--sign3 | --resume3) how=${1#--} team=$2 notary=$3 ;;
*) usage ;;
esac
out="$root/src-tauri/target/release/dmg"
[ "$how" = try ] || out="$out-signed"
app="$out/hurricane-party.app"
dmg="$out/hurricane-party-mac.dmg"
# What Apple is sent of the app, and the sign that it was built to the end.
sent="$out/app.zip"

# For trying, sealed in nobody's name and without the hardened runtime: under
# that, macOS lets a program load no library that carries no team's name.
with="--force --sign -"
if [ "$how" != try ]; then
  who=$(security find-identity -v -p codesigning |
    awk -v team="($team)" '/Developer ID Application/ && index($0, team) { print $2; exit }')
  [ -n "$who" ] || { echo "no Developer ID Application certificate for team $team here" >&2; exit 1; }
  with="--force --options runtime --timestamp --sign $who"
fi
# shellcheck disable=SC2086 # several words on purpose
seal() { codesign $with "$@"; }

build() {
  cd "$root"
  # What people get is what is in git.
  if [ "$how" = sign ]; then
    changes=$(git status --porcelain)
    [ -z "$changes" ] || { echo "there are changes here that are not committed" >&2; exit 1; }
  fi
  # First of all, so a build that fails leaves no older file to be taken for it.
  rm -rf "$out"
  echo "building $(git describe --tags --always --dirty)"
  # Rust writes into a program where each file of its source was, and here that
  # is somebody's home folder.
  export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/home"
  tools/fetch-sidecars.sh
  pnpm install --frozen-lockfile
  pnpm tauri build --bundles app --no-sign -- --locked
  made=src-tauri/target/release/bundle/macos/hurricane-party.app
  MACOSX_DEPLOYMENT_TARGET=$(plutil -extract LSMinimumSystemVersion raw "$made/Contents/Info.plist") \
    cargo build --release --locked --manifest-path crates/hp-companion/Cargo.toml

  mkdir -p "$out"
  ditto "$made" "$app"
  res="$app/Contents/Resources"
  mkdir "$app/Contents/Helpers" "$res/companions" "$res/licenses"
  install -m 755 crates/hp-companion/target/release/hp-companion "$app/Contents/Helpers/"
  # The companions that ship (packs.rs SHIPPED, D164), and the licences: the
  # sidecars' (D133), ours, and the one of the code that came from elsewhere.
  for name in captain wee-man senor-bones; do
    cp -R "skins/companions/$name" "$res/companions/"
  done
  cp licenses/* LICENSE THIRD-PARTY.md "$res/licenses/"
  for program in "$app/Contents/MacOS/hurricane-party" "$app/Contents/Helpers/hp-companion"; do
    if grep -qF "$HOME/" "$program"; then
      echo "$program has the path of this home folder in it" >&2
      exit 1
    fi
  done
  # codesign takes nothing that Finder or a download has left a mark on, and
  # git does not say that Finder has been in a folder.
  xattr -cr "$app"
  find "$app" -name .DS_Store -delete

  # yt-dlp first. Neither codesign nor Tauri sees that there are programs in
  # Resources, so each is found by what it is. Its Python goes as one thing, a
  # framework, and the program that loads them all goes last.
  ytdlp="$res/yt-dlp_macos"
  python="$ytdlp/_internal/Python.framework"
  find "$ytdlp" -type f ! -path "$python/*" ! -path "$ytdlp/yt-dlp_macos" |
    while IFS= read -r f; do
      case $(file -b "$f") in Mach-O*) printf '%s\0' "$f" ;; esac
    done > "$out/libraries"
  # shellcheck disable=SC2086
  xargs -0 codesign $with < "$out/libraries"
  rm "$out/libraries"
  seal "$python"
  seal "$ytdlp/yt-dlp_macos"
  seal "$app/Contents/MacOS/ffmpeg"
  seal --identifier dev.paperhurts.hurricane-party.companion "$app/Contents/Helpers/hp-companion"
  # deno keeps its maker's.
  seal "$app"
  codesign --verify --deep --strict "$app"
  if [ "$how" = sign ]; then
    ditto -c -k --keepParent "$app" "$out/new.zip"
    mv "$out/new.zip" "$sent"
  fi
}

pack() {
  disk="$out/disk"
  rm -rf "$disk"
  mkdir "$disk"
  ditto "$app" "$disk/hurricane-party.app"
  ln -s /Applications "$disk/Applications"
  # GitHub's Macs now and then call the new disk busy.
  n=1
  until hdiutil create -ov -volname hurricane-party -srcfolder "$disk" \
    -fs HFS+ -format UDZO "$out/new.dmg" > /dev/null; do
    [ $n -lt 4 ] || { echo "no .dmg could be made" >&2; exit 1; }
    n=$((n + 1))
    sleep 5
  done
  rm -rf "$disk"
  [ "$how" = try ] || codesign --force --timestamp --identifier dev.paperhurts.hurricane-party.dmg \
    --sign "$who" "$out/new.dmg"
  mv "$out/new.dmg" "$dmg"
}

# notarytool gave up. With the screen locked it says that the sign-in is not in
# the keychain, as if it had never been stored.
stuck() {
  echo "If that says no password was found for $notary, the Mac is most likely locked." >&2
  echo "Unlock it, then: tools/build-dmg.sh --resume $team $notary" >&2
  exit 1
}

# seen SENT STAPLED: have Apple look through SENT, and fix its word of it to
# STAPLED, which then opens on a Mac with no internet. Mostly minutes, and now
# and then days, so what Apple calls it is kept for --resume: the same thing
# sent twice only waits twice.
seen() {
  if xcrun stapler staple "$2" > /dev/null 2>&1; then return; fi
  if [ ! -s "$1.id" ]; then
    echo "sending $(basename "$1") to Apple"
    xcrun notarytool submit "$1" --keychain-profile "$notary" --output-format json > "$1.json" || stuck
    plutil -extract id raw -o "$1.id" "$1.json"
  fi
  id=$(cat "$1.id")
  xcrun notarytool wait "$id" --keychain-profile "$notary" --timeout 1h || true
  # Asked for again before Apple is asked how it went: the word itself can be
  # had without the sign-in, and the Mac may have locked itself meanwhile.
  if xcrun stapler staple "$2" > /dev/null 2>&1; then return; fi
  xcrun notarytool info "$id" --keychain-profile "$notary" --output-format json > "$1.json" || stuck
  case $(plutil -extract status raw "$1.json") in
  Accepted) xcrun stapler staple "$2" ;;
  "In Progress")
    echo "Apple is still looking. Later: tools/build-dmg.sh --resume $team $notary" >&2
    exit 1
    ;;
  *)
    xcrun notarytool log "$id" --keychain-profile "$notary" >&2
    exit 1
    ;;
  esac
}

if [ "$how" = resume ]; then
  [ -f "$sent" ] || { echo "nothing to go on with: $sent is not there" >&2; exit 1; }
else
  build
fi
if [ "$how" = try ]; then
  pack
else
  # The app first, and then the .dmg with it in: the app is what stays when
  # the .dmg has been thrown away.
  seen "$sent" "$app"
  [ -f "$dmg" ] || pack
  seen "$dmg" "$dmg"
  spctl --assess --type open --context context:primary-signature --verbose "$dmg"
fi
codesign -dvv "$app" 2>&1 | grep -E '^(Authority|Signature|TeamIdentifier)'
ls -lh "$dmg"
