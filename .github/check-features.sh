#!/usr/bin/env bash
# Builds and tests one selection of built-in drivers on a native target.
#
#   check-features.sh <target> none|anydoc|liteparse|both
#
# Only the tests that need PDFium can find it. Everything else, including the
# default installation, runs with PDFium on no loader path.
set -euo pipefail

fail() { echo "::error::$*" >&2; exit 1; }

target=${1:?Expected a Rust target}
selection=${2:?Expected none, anydoc, liteparse or both}

native=()        # Tests that need PDFium.
missing=()       # Ignored tests that need PDFium to be missing.
required=(fake)  # Tests that must not be compiled out.
case "$selection" in
  none)
    features=(--no-default-features)
    required+=(without_drivers)
    ;;
  # The default installation; check-compatibility.sh pins what it selects.
  anydoc)
    features=()
    required+=(format_coverage)
    ;;
  liteparse)
    features=(--no-default-features --features liteparse)
    required+=(without_drivers)
    native=(liteparse liteparse_capacity)
    missing=(
      missing_pdfium_leaves_the_strict_fake_working
      missing_pdfium_prevents_a_liteparse_default_from_booting
    )
    ;;
  both)
    features=(--all-features)
    required+=(format_coverage)
    native=(liteparse liteparse_capacity)
    missing=(
      missing_pdfium_leaves_the_strict_fake_working
      missing_pdfium_only_affects_explicit_liteparse_use
      missing_pdfium_prevents_a_liteparse_default_from_booting
    )
    ;;
  *) fail "Unknown selection: $selection" ;;
esac

cd "$(dirname "$0")/.."
host=$(rustc -vV | sed -n 's/^host: //p')
[[ $host == "$target" ]] || fail "Expected a native $target machine and toolchain, found $host"

# A separate directory, because ordinary builds copy PDFium beside the tests.
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/target/feature-checks}
unset LD_LIBRARY_PATH DYLD_LIBRARY_PATH DYLD_FALLBACK_LIBRARY_PATH

if [[ ${#native[@]} -gt 0 ]]; then
  environment=$(bash .github/provision-pdfium.sh "$target")
  while IFS='=' read -r name value; do export "$name=$value"; done <<<"$environment"
fi

log=$(mktemp)
trap 'rm -f "$log"' EXIT

# macOS ships Bash 3.2, where expanding an empty array is an unset variable.
cargo_test() { cargo test --locked ${features[@]+"${features[@]}"} "$@"; }

names() { cargo_test "$@" | sed -n 's/: test$//p' | sort; }

# Runs tests and requires exactly `$1` of them to pass. Cargo succeeds when a
# filter matches nothing or tests are ignored, so its exit status is not enough.
run() {
  local expected=$1 passed
  shift
  cargo_test "$@" 2>&1 | tee "$log"
  passed=$(awk '/^test result: ok\. / { sum += $4 } END { print sum + 0 }' "$log")
  [[ $expected -gt 0 && $passed == "$expected" ]] ||
    fail "$selection: expected $expected tests to pass, but $passed did: $*"
  total=$((total + passed))
}

# Runs everything selected by the arguments that is not ignored.
suite() {
  local all ignored
  all=$(names "$@" -- --list | grep -c . || true)
  ignored=$(names "$@" -- --list --ignored | grep -c . || true)
  run $((all - ignored)) "$@"
}

total=0
cargo build --locked ${features[@]+"${features[@]}"}

listed=$(names --lib --examples --tests -- --list --ignored)
expected=$(printf '%s\n' ${missing[@]+"${missing[@]}"} | sort)
[[ $listed == "$expected" ]] ||
  fail "$selection: ignored tests differ from the ones run here. Listed: $(xargs <<<"${listed:-none}"). Expected: $(xargs <<<"${expected:-none}")."

for test in "${required[@]}"; do
  [[ -n $(names --test "$test" -- --list) ]] || fail "$selection: no tests in $test"
done

for test in ${native[@]+"${native[@]}"}; do
  PDFIUM_LIB_PATH=$PAPERMUX_TEST_PDFIUM suite --test "$test"
done

for test in ${missing[@]+"${missing[@]}"}; do
  run 1 --test liteparse -- --ignored --exact "$test"
done

portable=(--lib --examples)
while read -r test; do
  [[ " ${native[*]-} " == *" $test "* ]] || portable+=(--test "$test")
done < <(cargo metadata --locked --no-deps --format-version 1 |
  jq -r '.packages[0].targets[] | select(.kind == ["test"]) | .name')
suite "${portable[@]}"
suite --doc

echo "- \`$selection\` on $target, $(rustc --version): $total passed, ${#missing[@]} of them without PDFium in their own process" |
  tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
