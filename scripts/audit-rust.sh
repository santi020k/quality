#!/bin/sh
set -eu

root="${XDG_CACHE_HOME:-$HOME/.cache}/quality/cargo-audit-0.23.0"
if [ ! -x "$root/bin/cargo-audit" ]; then
  cargo +stable install cargo-audit --locked --version 0.23.0 --root "$root"
fi
test "$("$root/bin/cargo-audit" --version)" = "cargo-audit 0.23.0"
"$root/bin/cargo-audit" audit --file Cargo.lock --deny warnings
