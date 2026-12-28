#!/usr/bin/env bash
# Provides the PDFium that matches the locked LiteParse and a Rust target, and
# fails unless the library is present and built for that target.
#
#   provision-pdfium.sh <target>
#
# Prints environment lines:
#   PAPERMUX_TEST_PDFIUM   directory holding the real library
#   PDFIUM_LIB_PATH        empty directory
#   PDFIUM_INCLUDE_PATH    PDFium's headers
#
# With the last two set, Cargo builds LiteParse without baking in or copying a
# library, so a test finds PDFium only when PDFIUM_LIB_PATH says so at run time.
set -euo pipefail

fail() { echo "::error::$*" >&2; exit 1; }

target=${1:?Expected a Rust target}
# File header: ELF or Mach-O magic, then the machine field.
case "$target" in
  x86_64-unknown-linux-gnu)  library=libpdfium.so    magic=7f454c46 machine_at=18 machine=3e00 ;;
  aarch64-unknown-linux-gnu) library=libpdfium.so    magic=7f454c46 machine_at=18 machine=b700 ;;
  aarch64-apple-darwin)      library=libpdfium.dylib magic=cffaedfe machine_at=4  machine=0c000001 ;;
  *) fail "No PDFium verification for $target" ;;
esac

host=$(rustc -vV | sed -n 's/^host: //p')
[[ $host == "$target" ]] || fail "Expected a native $target machine and toolchain, found $host"

cd "$(dirname "$0")/.."
version=$(cargo metadata --locked --format-version 1 --all-features |
  jq -er '[.packages[] | select(.name == "liteparse-pdfium-sys") | .version] |
    if length == 1 then .[0] else error("Expected one liteparse-pdfium-sys") end')
home=${PAPERMUX_PDFIUM_HOME:-$HOME/.cache/papermux-pdfium}/$version-$target
mkdir -p "$home/absent"

# The crate's own build script downloads the release for the target and checks
# its hash. Run it in a throwaway package so that no library reaches the real
# build. The copied lockfile keeps every version the same, without a network.
if [[ ! -d $home/pdfium-rs ]]; then
  build=$(mktemp -d)
  trap 'rm -rf "$build"' EXIT
  mkdir "$build/src"
  touch "$build/src/lib.rs"
  cp Cargo.lock "$build/"
  cat >"$build/Cargo.toml" <<EOF
[package]
name = "provision-pdfium"
edition = "2024"
[dependencies]
liteparse-pdfium-sys = { version = "=$version", default-features = false }
EOF
  env -u PDFIUM_LIB_PATH -u PDFIUM_INCLUDE_PATH \
    XDG_CACHE_HOME="$home" CARGO_TARGET_DIR="$build/target" \
    cargo check --offline --manifest-path "$build/Cargo.toml" >&2
fi

shopt -s nullglob
directories=("$home"/pdfium-rs/*/*/include)
[[ ${#directories[@]} == 1 ]] || fail "Expected one PDFium under $home, found ${#directories[@]}"
include=${directories[0]}
lib=${include%/include}/lib

[[ -f $lib/$library ]] || fail "PDFium is absent: $lib/$library"
[[ -z $(ls -A "$home/absent") ]] || fail "$home/absent must stay empty"

bytes() { od -An -v -tx1 -j "$1" -N "$2" "$lib/$library" | tr -d ' \n'; }
found="$(bytes 0 4) $(bytes "$machine_at" $((${#machine} / 2)))"
[[ $found == "$magic $machine" ]] ||
  fail "PDFium is not built for $target: header $found, expected $magic $machine"

echo "PDFium for $target: $lib/$library" >&2
echo "PAPERMUX_TEST_PDFIUM=$lib"
echo "PDFIUM_LIB_PATH=$home/absent"
echo "PDFIUM_INCLUDE_PATH=$include"
