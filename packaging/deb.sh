#!/bin/sh
# Build an installable .deb of the host tools (xcp-a2l and xcp-client) and
# the two demo servers (xcp_demo_c and xcp-demo-rust).
#
# The tools are the release binaries from client/target/release, the demo
# servers those of server-c/build and server-rust/target/release. Each demo's
# A2L goes to ${DEB_PREFIX}/share/a2l/<program>.a2l and its client.toml, pointed
# at that A2L, to ${DEB_PREFIX}/share/examples/<demo>. All are
# installed under ${DEB_PREFIX} (default /opt/e200-tooling). /usr/bin links
# each command onto the default PATH, and /etc/profile.d/e200-tooling.sh
# prepends ${DEB_PREFIX}/bin for login shells.
#
# `make deb` sets DEB_PREFIX, DEB_DEST and CLIENT_DIR and runs this script.
#
# A cross build (`make deb-rpi`, packaging/deb-rpi.sh) also sets DEB_ARCH,
# STRIP and the paths of each binary and A2L (XCP_A2L_BIN, XCP_CLIENT_BIN,
# DEMO_C_BIN, DEMO_RUST_BIN, DEMO_C_A2L, DEMO_RUST_A2L). When DEB_ARCH is not
# the host's architecture the packaged programs are not run.
set -eu

root=$(CDPATH= cd -- "$(dirname "$0")/.." && pwd)
prefix=${DEB_PREFIX:-/opt/e200-tooling}
dest=${DEB_DEST:-$root/build/deb}
client=${CLIENT_DIR:-$root/client}
demo_c=${DEMO_C_DIR:-$root/server-c}
demo_rust=${DEMO_RUST_DIR:-$root/server-rust}

pkg=e200-tooling
maintainer='dapperfu <dapperfu@users.noreply.github.com>'
# Libraries xcp-client loads with dlopen. dpkg-shlibdeps does not see them.
recommends='libdbus-1-3, libegl1, libvulkan1, libwayland-client0, libwayland-egl1, libx11-6, libx11-xcb1, libxcb1, libxcursor1, libxi6, libxkbcommon0, libxkbcommon-x11-0'

need() {
    command -v "$1" >/dev/null 2>&1 || {
        echo "$pkg: required command not found: $1" >&2
        exit 1
    }
}

need dpkg-deb
need dpkg-shlibdeps
need install
strip=${STRIP:-strip}
need "$strip"
need gzip

case "$prefix" in
    /*) ;;
    *)
        echo "$pkg: DEB_PREFIX must be an absolute path, got $prefix" >&2
        exit 1
        ;;
esac

version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$client/xcp-a2l/Cargo.toml" | head -n 1)
client_version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$client/xcp-client/Cargo.toml" | head -n 1)
if [ -z "$version" ]; then
    echo "$pkg: could not read the version from $client/xcp-a2l/Cargo.toml" >&2
    exit 1
fi
if [ "$version" != "$client_version" ]; then
    echo "$pkg: xcp-a2l is $version and xcp-client is $client_version" >&2
    exit 1
fi

host_arch=$(dpkg --print-architecture)
arch=${DEB_ARCH:-$host_arch}
a2l_bin=${XCP_A2L_BIN:-$client/target/release/xcp-a2l}
client_bin=${XCP_CLIENT_BIN:-$client/target/release/xcp-client}
demo_c_bin=${DEMO_C_BIN:-$demo_c/build/xcp_demo_c}
demo_rust_bin=${DEMO_RUST_BIN:-$demo_rust/target/release/xcp-demo-rust}
demo_c_a2l=${DEMO_C_A2L:-$demo_c/demo.a2l}
demo_rust_a2l=${DEMO_RUST_A2L:-$demo_rust/demo.a2l}
stage=$dest/stage
extract=$dest/extract
out=$dest/${pkg}_${version}_${arch}.deb

rm -rf "$stage" "$extract"
mkdir -p "$stage/DEBIAN" \
    "$stage$prefix/bin" \
    "$stage/usr/bin" \
    "$stage/etc/profile.d" \
    "$stage/usr/share/doc/$pkg"

for pair in "$a2l_bin:xcp-a2l" "$client_bin:xcp-client" \
    "$demo_c_bin:xcp_demo_c" "$demo_rust_bin:xcp-demo-rust"; do
    src=${pair%:*}
    bin=${pair##*:}
    if [ -x "$src" ]; then
        install -m 0755 "$src" "$stage$prefix/bin/$bin"
        "$strip" --strip-unneeded "$stage$prefix/bin/$bin"
        ln -s "$prefix/bin/$bin" "$stage/usr/bin/$bin"
    else
        echo "$pkg: missing $src (run make client demo-c demo-rust-server first)" >&2
        exit 1
    fi
done

mkdir -p "$stage$prefix/share/a2l"
for triple in "$demo_c:xcp_demo_c:$demo_c_a2l" "$demo_rust:xcp-demo-rust:$demo_rust_a2l"; do
    demo=${triple%%:*}
    rest=${triple#*:}
    bin=${rest%%:*}
    a2l=${rest#*:}
    name=$(basename "$demo")
    for f in "$a2l" "$demo/client.toml"; do
        if [ ! -f "$f" ]; then
            echo "$pkg: missing $f" >&2
            exit 1
        fi
    done
    install -m 0644 "$a2l" "$stage$prefix/share/a2l/$bin.a2l"
    mkdir -p "$stage$prefix/share/examples/$name"
    sed "s|^a2l *= *\"demo.a2l\"|a2l       = \"$prefix/share/a2l/$bin.a2l\"|" \
        "$demo/client.toml" > "$stage$prefix/share/examples/$name/client.toml"
    chmod 0644 "$stage$prefix/share/examples/$name/client.toml"
    grep -F "\"$prefix/share/a2l/$bin.a2l\"" "$stage$prefix/share/examples/$name/client.toml" >/dev/null || {
        echo "$pkg: could not point $name/client.toml at $bin.a2l" >&2
        exit 1
    }
done

sed "s|@PREFIX@|$prefix|g" > "$stage/etc/profile.d/e200-tooling.sh" <<'EOF'
# Host tools from the e200-tooling package.
# Login shells source this file and prepend @PREFIX@/bin to PATH.
# /usr/bin also links xcp-a2l, xcp-client and the demo servers, so those commands are on the
# default PATH for programs that do not source /etc/profile.
if [ -d @PREFIX@/bin ]; then
    case ":${PATH}:" in
        *:@PREFIX@/bin:*) ;;
        *) PATH="@PREFIX@/bin:${PATH}" ;;
    esac
    export PATH
fi
EOF
chmod 0644 "$stage/etc/profile.d/e200-tooling.sh"
sh -n "$stage/etc/profile.d/e200-tooling.sh"

{
    echo "xcp-tooling host tools (xcp-a2l, xcp-client) and demo servers."
    echo "Upstream: https://github.com/dapperfu/xcp-tooling"
    echo
    cat "$root/LICENSE"
} > "$stage/usr/share/doc/$pkg/copyright"
chmod 0644 "$stage/usr/share/doc/$pkg/copyright"

changelog=$dest/changelog
cat > "$changelog" <<EOF
$pkg ($version) unstable; urgency=medium

  * Package xcp-a2l, xcp-client and the demo servers xcp_demo_c and
    xcp-demo-rust under $prefix.

 -- $maintainer  $(date -R)
EOF
gzip -n -9 -c "$changelog" > "$stage/usr/share/doc/$pkg/changelog.Debian.gz"
rm -f "$changelog"
chmod 0644 "$stage/usr/share/doc/$pkg/changelog.Debian.gz"

printf '%s\n' /etc/profile.d/e200-tooling.sh > "$stage/DEBIAN/conffiles"
chmod 0644 "$stage/DEBIAN/conffiles"
find "$stage" -type d -exec chmod 0755 {} +

depdir=$dest/shlibdeps
rm -rf "$depdir"
mkdir -p "$depdir/debian"
cat > "$depdir/debian/control" <<EOF
Source: $pkg

Package: $pkg
Architecture: any
EOF
(
    cd "$depdir"
    dpkg-shlibdeps -O \
        "$stage$prefix/bin/xcp-a2l" \
        "$stage$prefix/bin/xcp-client" \
        "$stage$prefix/bin/xcp_demo_c" \
        "$stage$prefix/bin/xcp-demo-rust"
) > "$depdir/substvars"
depends=$(sed -n 's/^shlibs:Depends=//p' "$depdir/substvars")
rm -rf "$depdir"
case "$depends" in
    *libc6*) ;;
    *)
        echo "$pkg: dpkg-shlibdeps did not report libc6 ($depends)" >&2
        exit 1
        ;;
esac

# Apparent size, in KiB, of everything except DEBIAN/. Block counts are
# unreliable here: some workspaces report a block count near zero for the
# binaries, which would record Installed-Size as a few kilobytes.
size=$(
    find "$stage" -path "$stage/DEBIAN" -prune -o -printf '%s\n' |
        awk '{s += $1} END {printf "%d\n", int((s + 1023) / 1024)}'
)
if [ "$size" -lt 1024 ]; then
    echo "$pkg: Installed-Size ${size} KiB is too small for the host tools" >&2
    exit 1
fi

cat > "$stage/DEBIAN/control" <<EOF
Package: $pkg
Version: $version
Section: utils
Priority: optional
Architecture: $arch
Maintainer: $maintainer
Installed-Size: $size
Depends: $depends
Recommends: $recommends
Homepage: https://github.com/dapperfu/xcp-tooling
Description: Host tools for XCP measurement and calibration
 xcp-a2l writes an A2L file from a firmware ELF, linker map and nm listing.
 xcp-client plots measurements and edits calibrations.
 xcp_demo_c and xcp-demo-rust are demo ECUs (three waves, two counters) on
 SocketCAN and TCP/UDP port 5555; their A2L files are in
 $prefix/share/a2l and their client sessions in $prefix/share/examples.
 .
 The programs are installed under $prefix. Login shells prepend
 $prefix/bin to PATH. /usr/bin links each program, so the commands are on
 the default PATH.
EOF
chmod 0644 "$stage/DEBIAN/control"

rm -f "$out"
dpkg-deb --root-owner-group --build "$stage" "$out"

contents=$(dpkg-deb --contents "$out")
require_in_package() {
    echo "$contents" | grep -F "$1" >/dev/null || {
        echo "$pkg: package is missing $1" >&2
        exit 1
    }
}
require_in_package ".$prefix/bin/xcp-a2l"
require_in_package ".$prefix/bin/xcp-client"
require_in_package "./usr/bin/xcp-a2l -> $prefix/bin/xcp-a2l"
require_in_package "./usr/bin/xcp-client -> $prefix/bin/xcp-client"
for bin in xcp_demo_c xcp-demo-rust; do
    require_in_package ".$prefix/bin/$bin"
    require_in_package "./usr/bin/$bin -> $prefix/bin/$bin"
done
for bin in xcp_demo_c xcp-demo-rust; do
    require_in_package ".$prefix/share/a2l/$bin.a2l"
done
for name in server-c server-rust; do
    require_in_package ".$prefix/share/examples/$name/client.toml"
done
require_in_package "./etc/profile.d/e200-tooling.sh"

dpkg-deb -x "$out" "$extract"
link=$(readlink "$extract/usr/bin/xcp-a2l")
if [ "$link" != "$prefix/bin/xcp-a2l" ]; then
    echo "$pkg: /usr/bin/xcp-a2l points at $link" >&2
    exit 1
fi
# A foreign-architecture package cannot run here: stop before the smoke tests.
if [ "$arch" != "$host_arch" ]; then
    rm -rf "$stage" "$extract"
    echo "$out"
    exit 0
fi
"$extract$prefix/bin/xcp-a2l" --help >/dev/null 2>&1

test_profile=$dest/profile-test.sh
sed "s|$prefix|$extract$prefix|g" "$extract/etc/profile.d/e200-tooling.sh" > "$test_profile"
sh -n "$test_profile"
resolved=$(env -i PATH="/usr/bin:/bin" sh -c '. "$1"; . "$1"; command -v xcp-a2l' sh "$test_profile")
if [ "$resolved" != "$extract$prefix/bin/xcp-a2l" ]; then
    echo "$pkg: profile script resolved xcp-a2l to $resolved" >&2
    exit 1
fi
"$resolved" --help >/dev/null 2>&1

rm -rf "$stage" "$extract" "$test_profile"
echo "$out"
