#!/usr/bin/env sh
# Cross-compile unifi-frontend-proxy (Rust) for FreeBSD amd64 (OPNsense 24/25/26).
# Uses rustup + rust-lld + a cached minimal FreeBSD sysroot, like the sibling
# opnsense-os-* plugins. On a FreeBSD box it just builds natively.
set -eu
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
TARGET="x86_64-unknown-freebsd"
OUT_DIR="$REPO_ROOT/dist"
OUT_BIN="$OUT_DIR/unifi-frontend-proxy-freebsd-amd64"
SYSROOT_DIR="${FREEBSD_SYSROOT:-$REPO_ROOT/.freebsd-sysroot}"
FREEBSD_REL="${FREEBSD_REL:-14.4-RELEASE}"
BASE_TXZ_URL="https://download.freebsd.org/releases/amd64/${FREEBSD_REL}/base.txz"

mkdir -p "$OUT_DIR"
if [ "$(uname -s)" = "FreeBSD" ]; then
  echo "==> Building natively on FreeBSD..."
  (cd "$REPO_ROOT/daemon" && cargo build --release)
  cp "$REPO_ROOT/daemon/target/release/unifi-frontend-proxy" "$OUT_BIN"
  chmod +x "$OUT_BIN"
  ls -lh "$OUT_BIN"
  exit 0
fi

# Reuse a sibling plugin's cached sysroot when present (only if it carries
# the C headers ring needs; headerless caches are re-extracted locally).
if [ -z "${FREEBSD_SYSROOT:-}" ] && [ ! -f "$SYSROOT_DIR/usr/include/stdio.h" ]; then
  for sibling in opnsense-os-stealth-tunnels opnsense-os-proxycheap opnsense-os-whatsapp-bridge; do
    candidate="$REPO_ROOT/../$sibling/.freebsd-sysroot"
    if [ -f "$candidate/usr/lib/crt1.o" ] && [ -f "$candidate/lib/librt.so.1" ] \
       && [ -f "$candidate/usr/include/stdio.h" ]; then
      SYSROOT_DIR="$candidate"
      echo "==> Reusing cached FreeBSD sysroot at $SYSROOT_DIR"
      break
    fi
  done
fi
if ! rustup target list --installed 2>/dev/null | grep -q "^${TARGET}$"; then
  echo "==> Installing Rust target ${TARGET}..."
  rustup target add "$TARGET"
fi
RUST_LLD="$(find "$(rustc --print sysroot)" -name 'rust-lld' -type f 2>/dev/null | head -n 1 || true)"
[ -n "$RUST_LLD" ] || { echo "ERROR: rust-lld not found" >&2; exit 1; }
# ring compiles C against the sysroot, so it needs the FreeBSD headers,
# not just the linker libs. A headerless cache (older sibling caches) is
# re-extracted.
if [ ! -f "$SYSROOT_DIR/usr/lib/crt1.o" ] || [ ! -f "$SYSROOT_DIR/lib/librt.so.1" ] \
   || [ ! -f "$SYSROOT_DIR/usr/include/stdio.h" ]; then
  echo "==> Downloading minimal FreeBSD ${FREEBSD_REL} linker sysroot..."
  rm -rf "$SYSROOT_DIR"
  mkdir -p "$SYSROOT_DIR"
  curl -fL "$BASE_TXZ_URL" | tar -xJf - -C "$SYSROOT_DIR" \
    './usr/lib/crt*.o' './usr/lib/Scrt*.o' './usr/lib/libc.so*' \
    './usr/lib/libc_nonshared.a' './usr/lib/libssp_nonshared.a' \
    './usr/lib/libm.so*' './usr/lib/libthr.so*' './usr/lib/libpthread.so*' \
    './usr/lib/librt.so*' './usr/lib/libutil.so*' './usr/lib/libgcc_s.so*' \
    './usr/lib/libcompiler_rt.a' './usr/lib/libgcc.a' './lib/libc.so*' \
    './lib/libm.so*' './lib/librt.so*' './lib/libthr.so*' './lib/libutil.so*' \
    './lib/libgcc_s.so*' './usr/include/*' 2>/dev/null || true
  [ -f "$SYSROOT_DIR/usr/lib/crt1.o" ] || { echo "ERROR: sysroot extract failed" >&2; exit 1; }
  [ -f "$SYSROOT_DIR/usr/include/stdio.h" ] || { echo "ERROR: sysroot has no C headers" >&2; exit 1; }
fi
LINKER_WRAPPER="$SYSROOT_DIR/freebsd-lld.sh"
cat > "$LINKER_WRAPPER" <<EOF
#!/usr/bin/env sh
exec "$RUST_LLD" "\$@" --sysroot=${SYSROOT_DIR}
EOF
chmod +x "$LINKER_WRAPPER"
echo "==> Cross-compiling unifi-frontend-proxy for ${TARGET}..."
cd "$REPO_ROOT/daemon"
CARGO_TARGET_X86_64_UNKNOWN_FREEBSD_LINKER="$LINKER_WRAPPER" \
CC_x86_64_unknown_freebsd="${CC_X86_64_UNKNOWN_FREEBSD:-clang}" \
CFLAGS_x86_64_unknown_freebsd="--sysroot=${SYSROOT_DIR}" \
RUSTFLAGS="-C linker-flavor=ld.lld -C link-arg=--sysroot=${SYSROOT_DIR} -C link-arg=-L${SYSROOT_DIR}/usr/lib -C link-arg=-L${SYSROOT_DIR}/lib -C link-arg=--dynamic-linker=/libexec/ld-elf.so.1" \
  cargo build --release --target "$TARGET"
cp "target/${TARGET}/release/unifi-frontend-proxy" "$OUT_BIN"
chmod +x "$OUT_BIN"
file "$OUT_BIN"
ls -lh "$OUT_BIN"
