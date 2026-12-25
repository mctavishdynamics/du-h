#!/usr/bin/env bash
# Builds the desktop app for the system that it runs on and packs it: the
# command `drive` with its daemon, the window and the recovery reader.
#
#   scripts/package-desktop.sh <version> [notices]
#
# It writes target/packages/drive-<version>-<system>-<processor>.tar.gz, or
# .zip on Windows and macOS. `notices` is the file with the licences of the
# libraries; .github/workflows/desktop.yml makes it with cargo-about.
set -euo pipefail
cd "$(dirname "$0")/.."
version="$1" notices="${2:-}"
commit="$(git rev-parse HEAD)"
out="$PWD/target/packages"
exe=
case "$(uname -s)" in
  Linux) system=linux ;;
  Darwin) system=macos ;;
  MINGW* | MSYS*) system=windows exe=.exe ;;
  *) echo "no package for $(uname -s)" >&2; exit 2 ;;
esac
processor="$(rustc -vV | sed -n 's/^host: \([^-]*\)-.*/\1/p')"
name="drive-$version-$system-$processor"

# On Windows the C library goes into the programs, so that nobody has to
# install it.
flags=
[ $system != windows ] || flags="-C target-feature=+crt-static"
[ $system != macos ] || export MACOSX_DEPLOYMENT_TARGET=12.0
export RUSTFLAGS="${RUSTFLAGS:-} $flags"
cargo build --release --locked --target-dir target/package -p drive-daemon --bin drive
cargo build --release --locked --target-dir target/package -p drive-recover --bin drive-recover
(cd desktop && DRIVE_COMMIT="$commit" cargo build --release --locked --target-dir ../target/package-window)

rm -rf "$out/$name"
mkdir -p "$out/$name"
case $system in
  linux) how="Run ./install.sh in this folder. It installs or updates the drive for your user." ;;
  windows)
    how="Move this folder to where it can stay and start drive-desktop.exe. The programs
have no signature, so Windows asks once: More info, Run anyway. To start the
daemon at each sign-in, run in a terminal here: drive.exe autostart on
To update, end drive.exe and replace the folder. Keys and state are elsewhere.

The drive on Windows is new and little tried. Keep a copy of your files." ;;
  macos)
    how="Move Drive.app to Applications. It has no signature of Apple, so macOS refuses it
at first: open it once, then allow it in System Settings, Privacy & Security.
To start the daemon at each sign-in, run in a terminal:
/Applications/Drive.app/Contents/MacOS/drive autostart on

The drive on macOS is new and little tried. Keep a copy of your files." ;;
esac
{
  while IFS= read -r line; do
    line="${line//@VERSION@/$version}" line="${line//@COMMIT@/${commit:0:12}}" line="${line//@SYSTEM@/$system}"
    printf '%s\n' "${line//@HOW@/$how}"
  done <deploy/desktop/README.txt
} >"$out/$name/README.txt"
cp LICENSE "$out/$name/"
if [ -n "$notices" ]; then cp "$notices" "$out/$name/THIRD-PARTY.txt"; fi

to="$out/$name"
if [ $system = macos ]; then
  to="$out/$name/Drive.app/Contents/MacOS"
  mkdir -p "$to" "$to/../Resources"
  sed "s/@VERSION@/$version/" deploy/desktop/Info.plist >"$to/../Info.plist"
  sips -s format icns web/app/public/icon-512.png --out "$to/../Resources/drive.icns" >/dev/null
fi
cp "target/package/release/drive$exe" "target/package/release/drive-recover$exe" \
  "target/package-window/release/drive-desktop$exe" "$to/"
cd "$out"
case $system in
  linux)
    cp ../../deploy/desktop/install.sh "$name/"
    mkdir "$name/share"
    cp ../../deploy/drive.desktop ../../deploy/drive-daemon.service "$name/share/"
    cp ../../web/app/public/icon.svg "$name/share/drive.svg"
    tar -czf "$name.tar.gz" "$name"
    ;;
  windows) rm -f "$name.zip"; 7z a -tzip "$name.zip" "$name" >/dev/null ;;
  macos)
    # A signature of nobody: the processors of Apple start nothing without one.
    codesign --force --deep --sign - "$name/Drive.app"
    codesign --verify --deep --strict "$name/Drive.app"
    rm -f "$name.zip"
    ditto -c -k --keepParent "$name" "$name.zip"
    ;;
esac
rm -rf "${name:?}"
ls -l "$name".*
