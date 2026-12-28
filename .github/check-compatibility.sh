#!/usr/bin/env bash
set -euo pipefail

framework=${1:?Expected baseline or latest-0.4}
case "$framework" in
  baseline|latest-0.4) ;;
  *) echo "Unknown framework selection: $framework" >&2; exit 1 ;;
esac

# Keep the selections in check-features.sh and ci.yml exhaustive.
cargo metadata --locked --offline --no-deps --format-version 1 | jq -e '
  .packages[0] |
  if .features != {
    "default": ["anydoc"],
    "anydoc": ["dep:anydoc"],
    "liteparse": ["dep:liteparse", "dep:liteparse-pdfium"]
  } then
    error("Update the CI feature combinations for the changed Cargo features")
  elif [.dependencies[] | select(.name == "laravel-rust") | [.req, .uses_default_features]]
       != [["^0.4.0", false]] then
    error("Expected Laravel Rust ^0.4.0 with default features disabled")
  else true end
' >/dev/null

# Inspect the resolved graph, including features unified through other dependencies.
check_graph() {
  local mode=$1
  shift
  cargo metadata --locked --offline --format-version 1 "$@" |
    jq -er --arg mode "$mode" --arg framework "$framework" '
      INDEX(.resolve.nodes[]; .id) as $nodes |
      [.packages[] | select($nodes[.id] != null)] as $active |
      [$active[] | select(.name == "laravel-rust")] as $laravel |
      ($mode == "liteparse" or $mode == "both") as $liteparse |
      if any($active[]; .name == "anydoc") != ($mode == "default" or $mode == "both") then
        error("Unexpected AnyDoc dependency graph for \($mode)")
      elif any(["liteparse", "liteparse-pdfium", "liteparse-pdfium-sys"][];
               . as $name | any($active[]; .name == $name) != $liteparse) then
        error("Unexpected LiteParse or PDFium dependency graph for \($mode)")
      elif any($active[]; .name == "liteparse" and ($nodes[.id].features | length) != 0) then
        error("Unexpected upstream LiteParse features for \($mode)")
      elif ($laravel | length) != 1 then
        error("Expected exactly one Laravel Rust version")
      else
        $laravel[0] |
        if (.version | test("^0[.]4[.][0-9]+$") | not) or
           ($framework == "baseline" and .version != "0.4.0") then
          error("Unexpected Laravel Rust version \(.version)")
        elif $nodes[.id].features | index("default") then
          error("Laravel Rust defaults enabled")
        else "- \($mode) build with Laravel Rust \(.version)" end
      end
    '
}

rustc --version
check_graph default
check_graph custom --no-default-features
check_graph liteparse --no-default-features --features liteparse
check_graph both --all-features
