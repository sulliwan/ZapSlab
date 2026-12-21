# Builder image for ZapSlab.
#
# Pinned Rust stable + wasm32 target + wasm-bindgen CLI (must match the
# wasm-bindgen pin in Cargo.toml) + binaryen for wasm-opt.
#
# The pinned gpui revision tracks Rust 1.100 (its rust-toolchain.toml), so the
# default image uses that toolchain. Override with e.g. RUST_IMAGE=rust:1.100-slim.

ARG RUST_IMAGE=rust:1.100-bookworm
FROM ${RUST_IMAGE}

ARG WASM_BINDGEN_VERSION=0.2.127

RUN rustup target add wasm32-unknown-unknown

RUN apt-get update \
 && apt-get install -y --no-install-recommends binaryen \
 && rm -rf /var/lib/apt/lists/*

RUN cargo install wasm-bindgen-cli --version ${WASM_BINDGEN_VERSION} --locked

# Large git dependencies (the gpui repo) clone more reliably through git itself
# than through cargo's bundled libgit2.
ENV CARGO_NET_GIT_FETCH_WITH_CLI=true
