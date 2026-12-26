#!/bin/sh
# venhall_dsp_wasm.wasm üretir. Kullanım: ./build.sh
set -eu
crate=$(dirname "$0")
CARGO_PROFILE_RELEASE_LTO=fat CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 CARGO_PROFILE_RELEASE_PANIC=abort \
  cargo build --manifest-path "$crate/Cargo.toml" --release --target wasm32-unknown-unknown
echo "${CARGO_TARGET_DIR:-<workspace>/target}/wasm32-unknown-unknown/release/venhall_dsp_wasm.wasm"
