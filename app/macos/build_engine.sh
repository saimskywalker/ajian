#!/bin/sh
# Builds the Rust engine (engine/ajian-ffi) and puts its library into the
# app bundle. Xcode runs this as a build phase of the Runner target.
set -eu

# Xcode starts scripts with a short PATH that does not hold cargo.
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"
if ! command -v cargo >/dev/null 2>&1; then
  echo "error: cargo was not found. Install Rust from https://rustup.rs to build the engine." >&2
  exit 1
fi

ENGINE="$SRCROOT/../../engine"
NAME=libajian_ffi.dylib
BUILT=""
# One build per architecture the app is built for, then one fat library.
for ARCH in $ARCHS; do
  case "$ARCH" in
    arm64) TARGET=aarch64-apple-darwin ;;
    x86_64) TARGET=x86_64-apple-darwin ;;
    *) echo "error: the engine is not built for $ARCH" >&2; exit 1 ;;
  esac
  # rustup takes the toolchain from engine/rust-toolchain.toml, so it has to
  # run inside that folder.
  if ! (cd "$ENGINE" && rustup target list --installed 2>/dev/null | grep -qx "$TARGET"); then
    echo "error: the Rust target $TARGET is missing. Run: (cd engine && rustup target add $TARGET)" >&2
    exit 1
  fi
  (cd "$ENGINE" && cargo build --release -p ajian-ffi --target "$TARGET")
  BUILT="$BUILT $ENGINE/target/$TARGET/release/$NAME"
done

DEST="$BUILT_PRODUCTS_DIR/$FRAMEWORKS_FOLDER_PATH"
mkdir -p "$DEST"
# shellcheck disable=SC2086
lipo -create $BUILT -output "$DEST/$NAME"
install_name_tool -id "@rpath/$NAME" "$DEST/$NAME"
# Code inside a bundle must be signed before the bundle is; without an
# identity (a local debug build) it is signed ad hoc.
codesign --force --sign "${EXPANDED_CODE_SIGN_IDENTITY:--}" "$DEST/$NAME"
