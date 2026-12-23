#!/usr/bin/env bash
# Emit the cold-start file type catalog beside the Android resource classes.
set -euo pipefail
dir=$1/so/stencil/platform
mkdir -p "$dir"
cargo run --quiet --locked -p stencil-filetype --example android_catalog \
    --target "$(rustc -vV | sed -n 's/^host: //p')" >"$dir/FileMediaCatalog.java"
