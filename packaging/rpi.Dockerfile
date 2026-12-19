# Cross-build environment for `make deb-rpi`: Raspberry Pi OS (Debian
# bookworm) on arm64 or armhf, built on an amd64 host.
# Bookworm's glibc keeps the binaries runnable on Raspberry Pi OS bookworm
# and newer.
FROM debian:bookworm

ARG RUST_VERSION=stable

RUN dpkg --add-architecture arm64 && dpkg --add-architecture armhf && \
    apt-get update && \
    apt-get install -y --no-install-recommends \
        ca-certificates curl cmake make pkg-config dpkg-dev file \
        build-essential \
        crossbuild-essential-arm64 crossbuild-essential-armhf \
        libc6-dev:arm64 libc6-dev:armhf && \
    rm -rf /var/lib/apt/lists/*

ENV RUSTUP_HOME=/opt/rustup \
    PATH=/opt/cargo/bin:$PATH
RUN curl -sSf https://sh.rustup.rs | \
        CARGO_HOME=/opt/cargo sh -s -- -y --no-modify-path --profile minimal \
        --default-toolchain "$RUST_VERSION" \
        --target aarch64-unknown-linux-gnu --target armv7-unknown-linux-gnueabihf && \
    chmod -R a+rX /opt/rustup /opt/cargo
