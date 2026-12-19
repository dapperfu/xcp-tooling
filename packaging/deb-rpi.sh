#!/bin/sh
# Cross-build the e200-tooling .deb for a Raspberry Pi. `make deb-rpi` runs
# this inside the image from packaging/rpi.Dockerfile, with the repository
# mounted at the current directory.
#
#   RPI_ARCH  arm64 (default; 64-bit Raspberry Pi OS: Pi 3/4/5, Zero 2)
#             or armhf (32-bit ARMv7: Pi 2/3/4; not Pi 1 or Zero)
#
# Everything is built under build/rpi-<arch>: the cross binaries, and a native
# xcp-a2l that writes the demo A2Ls from the cross ELFs. The package goes to
# build/deb-rpi.
set -eu

root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
arch=${RPI_ARCH:-arm64}
case "$arch" in
    arm64) triple=aarch64-unknown-linux-gnu gnu=aarch64-linux-gnu ;;
    armhf) triple=armv7-unknown-linux-gnueabihf gnu=arm-linux-gnueabihf ;;
    *)
        echo "deb-rpi: RPI_ARCH must be arm64 or armhf, got $arch" >&2
        exit 1
        ;;
esac

out=$root/build/rpi-$arch
mkdir -p "$out"
# The toolchain in /opt is read-only for the build user: keep the registry here.
export CARGO_HOME=$root/build/rpi-cargo

triple_var=$(echo "$triple" | tr 'a-z-' 'A-Z_')
triple_cc=$(echo "$triple" | tr '-' '_')
export "CARGO_TARGET_${triple_var}_LINKER=$gnu-gcc"
export "CC_${triple_cc}=$gnu-gcc"
export "AR_${triple_cc}=$gnu-ar"
export PKG_CONFIG_ALLOW_CROSS=1
export PKG_CONFIG_LIBDIR=/usr/lib/$gnu/pkgconfig:/usr/share/pkgconfig

# Native xcp-a2l for this container, to read the cross ELFs.
CARGO_TARGET_DIR=$out/host cargo build --release --locked \
    --manifest-path "$root/client/Cargo.toml" -p xcp-a2l
a2l_tool=$out/host/release/xcp-a2l

# Client tools.
CARGO_TARGET_DIR=$out/client cargo build --release --locked \
    --manifest-path "$root/client/Cargo.toml" --workspace --target "$triple"
bin=$out/client/$triple/release

# Rust demo server.
CARGO_TARGET_DIR=$out/server-rust cargo build --release --locked \
    --manifest-path "$root/server-rust/Cargo.toml" --target "$triple"
demo_rust=$out/server-rust/$triple/release/xcp-demo-rust
"$a2l_tool" --elf "$demo_rust" --out "$out/xcp-demo-rust.a2l"

# C demo server.
cmake -S "$root/server-c" -B "$out/server-c" \
    -DCMAKE_BUILD_TYPE="${BUILD_TYPE:-RelWithDebInfo}" \
    -DCMAKE_SYSTEM_NAME=Linux \
    -DCMAKE_SYSTEM_PROCESSOR="${gnu%%-*}" \
    -DCMAKE_C_COMPILER="$gnu-gcc"
cmake --build "$out/server-c" --target xcp_demo_c
"$a2l_tool" --elf "$out/server-c/xcp_demo_c" --map "$out/server-c/xcp_demo_c.map" \
    --out "$out/xcp_demo_c.a2l"

DEB_ARCH=$arch \
STRIP=$gnu-strip \
DEB_DEST=${DEB_DEST:-$root/build/deb-rpi} \
XCP_A2L_BIN=$bin/xcp-a2l \
XCP_CLIENT_BIN=$bin/xcp-client \
DEMO_C_BIN=$out/server-c/xcp_demo_c \
DEMO_RUST_BIN=$demo_rust \
DEMO_C_A2L=$out/xcp_demo_c.a2l \
DEMO_RUST_A2L=$out/xcp-demo-rust.a2l \
    "$root/packaging/deb.sh"
