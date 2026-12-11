#!/usr/bin/env bash
# Build packages for the host's native Linux architecture. x86_64 also builds Windows x64.
# Run on each architecture: docker run --rm -v "$PWD:/src" -w /src rust:1-bookworm bash scripts/build-release.sh
set -euo pipefail
VER=$(awk -F'"' '/^version = / {print $2; exit}' Cargo.toml)
ARCH=$(uname -m)
case "$ARCH" in
  x86_64) DEB_ARCH=amd64; PORT=18098; EXTRA=(gcc-mingw-w64-x86-64 zip);;
  aarch64) DEB_ARCH=arm64; PORT=18099; EXTRA=();;
  *) echo "Unsupported release build host: $ARCH" >&2; exit 1;;
esac
printf 'Building %s natively on %s\n' "$VER" "$ARCH"
apt_opts=(-o Acquire::Retries=2 -o Acquire::http::Timeout=30 -o Acquire::https::Timeout=30)
apt-get "${apt_opts[@]}" update -qq >/dev/null
apt-get "${apt_opts[@]}" install -y -qq --no-install-recommends musl-tools rpm curl ca-certificates file binutils "${EXTRA[@]}" >/dev/null
mkdir -p out
OUT=$(mktemp -d "$PWD/out/.build-${ARCH}.XXXXX")
trap 'rm -rf -- "$OUT"' EXIT
linux_target="$ARCH-unknown-linux-musl"
rustup target add "$linux_target"
CC=musl-gcc CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=musl-gcc \
  CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=musl-gcc \
  cargo build --locked --release -p gateway --target "$linux_target"
linux="wenexus-$ARCH-linux-musl"
install -m 755 "target/$linux_target/release/wenexus" "$OUT/$linux"
file "$OUT/$linux"
readelf -lW "$OUT/$linux" > "$OUT/elf-inspect.tmp"
if grep -q 'INTERP' "$OUT/elf-inspect.tmp"; then echo 'Linux executable is not static' >&2; exit 1; fi
rm "$OUT/elf-inspect.tmp"
(cd "$OUT" && tar czf "$linux.tar.gz" "$linux")
mk_deb() { # arch binary
  local arch=$1 bin=$2 d
  d=$(mktemp -d)
  mkdir -p "$d/DEBIAN" "$d/usr/local/bin"
  cp "$bin" "$d/usr/local/bin/wenexus"
  cat > "$d/DEBIAN/control" <<EOF2
Package: wenexus
Version: $VER
Architecture: $arch
Maintainer: WeNexus maintainers
Description: WeCom gateway - single static binary, web console embedded
EOF2
  dpkg-deb --build --root-owner-group "$d" "$OUT/wenexus_${VER}_${arch}.deb" >/dev/null
  rm -rf "$d"
}
mk_deb "$DEB_ARCH" "$OUT/$linux"

mk_rpm() { # arch binary
  local arch=$1 bin=$2 top
  top=$(mktemp -d); mkdir -p "$top"/{BUILD,RPMS,SOURCES,SPECS,SRPMS}
  cp "$bin" "$top/SOURCES/wenexus"
  cat > "$top/SPECS/wenexus.spec" <<EOF2
Name: wenexus
Version: $VER
Release: 1
Summary: WeCom gateway - single static binary, web console embedded
License: MIT
Source0: wenexus
%global __strip /bin/true
%define debug_package %{nil}
%description
WeCom gateway, single static binary, web console embedded.
%install
mkdir -p %{buildroot}/usr/local/bin
cp %{SOURCE0} %{buildroot}/usr/local/bin/wenexus
%files
/usr/local/bin/wenexus
EOF2
  rpmbuild --define "_topdir $top" --target "$arch" -bb "$top/SPECS/wenexus.spec" >/dev/null
  cp "$top"/RPMS/*/*.rpm "$OUT"/
  rm -rf "$top"
}
mk_rpm "$ARCH" "$OUT/$linux"

# Use distinct local ports, and reap each process before starting the next.
smoke() ( # binary port
  bin=$(realpath "$1"); port=$2
  d=$(mktemp -d)
  pid=
  cleanup() {
    if [ -n "$pid" ]; then
      kill "$pid" 2>/dev/null || true
      wait "$pid" 2>/dev/null || true
    fi
    rm -rf -- "$d"
  }
  trap cleanup EXIT
  cd "$d"
  if curl -sS --max-time 1 "http://127.0.0.1:$port/healthz" >/dev/null 2>&1; then
    echo "smoke port already in use: $port" >&2
    exit 1
  fi
  GATEWAY_MASTER_KEY=$(printf 'a%.0s' $(seq 64)) GATEWAY_ADMIN_TOKEN=smoketest-token-1234 \
    LISTEN="127.0.0.1:$port" "$bin" >log 2>&1 &
  pid=$!
  for i in $(seq 20); do
    kill -0 "$pid" 2>/dev/null || break
    if [ "$(curl -fsS --max-time 1 "http://127.0.0.1:$port/healthz" 2>/dev/null)" = ok ] && kill -0 "$pid" 2>/dev/null; then
      echo "smoke ok: $(basename "$bin")"
      exit 0
    fi
    sleep 1
  done
  echo "smoke FAILED: $bin" >&2
  cat log >&2
  exit 1
)
smoke "$OUT/$linux" "$PORT"
if [ "$ARCH" = x86_64 ]; then
  windows_target=x86_64-pc-windows-gnu
  rustup target add "$windows_target"
  CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc \
    CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc \
    cargo build --locked --release -p gateway --target "$windows_target"
  windows=wenexus-x86_64-windows.exe
  install -m 755 "target/$windows_target/release/wenexus.exe" "$OUT/$windows"
  file "$OUT/$windows" | tee /dev/stderr | grep -E 'PE32\+.*x86-64'
  (cd "$OUT" && zip -q wenexus-x86_64-windows.zip "$windows")
fi
# Only publish fully built and checked files to the caller's output directory.
install -d "out/$ARCH"
mv -f "$OUT"/* "out/$ARCH/"
ls -l "out/$ARCH"
