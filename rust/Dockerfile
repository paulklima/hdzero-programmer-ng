# Build image for the Rust tool. Used by the top-level Makefile (`make build`, `make test`, ...).
# Debian bookworm (glibc 2.36) keeps the produced Linux binary compatible with older distros.
# Same version as rust/rust-toolchain.toml.
FROM rust:1.100.1-bookworm

ARG NICE=10
RUN nice -n ${NICE} rustup component add clippy rustfmt \
 && nice -n ${NICE} rustup target add wasm32-unknown-unknown
