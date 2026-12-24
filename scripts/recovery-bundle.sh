#!/bin/sh
# Builds the download of the recovery readers: everything that an owner needs
# besides the kit and the storage, in one zip with checksums.
#
#   scripts/recovery-bundle.sh [folder]     (default: target/recovery)
#
# It writes recovery-reader.zip and recovery-reader.zip.sha256 there. The Go
# reader is built for every platform below. The Rust reader is built for Linux
# on x86-64: as a static program when the musl target and musl-gcc are here,
# else for the C library of this computer. The README in the zip says what it
# holds and what was not built.
set -eu
cd "$(dirname "$0")/.."
root=$(pwd)
out=${1:-target/recovery}
mkdir -p "$out"
out=$(cd "$out" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
kit=$work/recovery-reader
mkdir "$kit"
target=${CARGO_TARGET_DIR:-$root/target}

# No path of this computer goes into a program.
remap="--remap-path-prefix=$root=drive --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo --remap-path-prefix=$HOME=home"
musl=x86_64-unknown-linux-musl
libdir=$(rustc --print target-libdir --target $musl 2>/dev/null || true)
mkdir "$kit/linux-x86_64"
if [ -d "$libdir" ] && command -v musl-gcc >/dev/null; then
  CC_x86_64_unknown_linux_musl=musl-gcc RUSTFLAGS="$remap" \
    cargo build --release --locked -p drive-recover --target $musl
  cp "$target/$musl/release/drive-recover" "$kit/linux-x86_64/"
  linux="It is static and runs on every Linux."
elif [ "$(uname -sm)" = "Linux x86_64" ]; then
  gnu=x86_64-unknown-linux-gnu
  RUSTFLAGS="$remap" cargo build --release --locked -p drive-recover --target $gnu
  cp "$target/$gnu/release/drive-recover" "$kit/linux-x86_64/"
  linux="It needs glibc $(ldd --version | sed -n '1s/.* //p') or later. On an older Linux use drive-recover-go."
else
  linux="It was not built here."
fi
strip "$kit/linux-x86_64/drive-recover" 2>/dev/null || true

for platform in linux/amd64 linux/arm64 darwin/arm64 darwin/amd64 windows/amd64 windows/arm64; do
  case $platform in
    linux/amd64) dir=linux-x86_64 ;;
    linux/arm64) dir=linux-arm64 ;;
    darwin/arm64) dir=macos-apple-silicon ;;
    darwin/amd64) dir=macos-intel ;;
    windows/amd64) dir=windows-x86_64 ;;
    windows/arm64) dir=windows-arm64 ;;
  esac
  mkdir -p "$kit/$dir"
  exe=
  [ "${platform%/*}" != windows ] || exe=.exe
  (cd readers/go && CGO_ENABLED=0 GOOS=${platform%/*} GOARCH=${platform#*/} \
    go build -trimpath -buildvcs=false -ldflags="-s -w" -o "$kit/$dir/drive-recover-go$exe" ./cmd/drive-recover-go)
done

cp docs/RESTORE.md docs/ARCHIVE-FORMAT.md "$kit/"
mkdir "$kit/sample"
cp -R fixtures/archives/history/vault.kit fixtures/archives/history/store "$kit/sample/"

# The sources of both readers, enough to build them without this repository.
src=$kit/source
mkdir -p "$src/crates" "$src/readers"
cp -R crates/drive-archive crates/drive-recover "$src/crates/"
cp -R readers/go "$src/readers/"
cp Cargo.lock "$src/"
sed 's|^members = .*|members = ["crates/drive-archive", "crates/drive-recover"]|; /^exclude = /d' Cargo.toml >"$src/Cargo.toml"

cat >"$kit/README.txt" <<END
THE RECOVERY READERS OF THE DRIVE

With one of these programs, your recovery kit and the storage you get every file
back, without the service, an account or a password of it. Start with RESTORE.md.
Keep this folder with your recovery kit. It holds no secret.

drive-recover      The full reader. It reads folders and S3 buckets.
                   linux-x86_64 only. $linux
drive-recover-go   A second reader, written independently. It reads folders; copy a
                   bucket to a disk first. It is there for Linux (x86-64 and ARM),
                   macOS (Apple silicon and Intel) and Windows (x86-64 and ARM).

Not built: drive-recover for macOS, Windows and Linux on ARM.
sample/ is a small vault with its kit, to try a reader on.
ARCHIVE-FORMAT.md says how the stored files are built, for anybody who has to write
a new reader.
SHA256SUMS holds the checksum of every other file: sha256sum -c SHA256SUMS

Build from source/ with Rust 1.99 or later, or with Go 1.27 or later:
  cd source && cargo build --release -p drive-recover
  cd source/readers/go && go build ./cmd/drive-recover-go
END

(cd "$kit" && find . -type f ! -name SHA256SUMS | sed 's|^\./||' | LC_ALL=C sort | xargs -d '\n' sha256sum >SHA256SUMS)

# The same files give the same zip: names in order, one fixed time.
python3 - "$work" "$out/recovery-reader.zip.part" <<'END'
import os, stat, sys, zipfile
top, out = sys.argv[1:]
files = sorted(os.path.join(d, f) for d, _, fs in os.walk(os.path.join(top, "recovery-reader")) for f in fs)
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
    for path in files:
        info = zipfile.ZipInfo(os.path.relpath(path, top), (2000, 1, 1, 0, 0, 0))
        name = os.path.basename(path)
        mode = 0o755 if name.startswith("drive-recover") and "/source/" not in path else 0o644
        info.external_attr = (stat.S_IFREG | mode) << 16
        info.compress_type = zipfile.ZIP_DEFLATED
        with open(path, "rb") as f:
            z.writestr(info, f.read(), compresslevel=9)
END
mv "$out/recovery-reader.zip.part" "$out/recovery-reader.zip"
(cd "$out" && sha256sum recovery-reader.zip >recovery-reader.zip.sha256)
echo "wrote $out/recovery-reader.zip ($(wc -c <"$out/recovery-reader.zip") bytes)"
