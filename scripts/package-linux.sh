#!/bin/bash
# 墨映 MOYIN · Linux 打包脚本
# 把 cargo release 可执行文件、FFmpeg 及传递依赖动态库打进独立目录并压缩为 tar.gz。
# 用法：scripts/package-linux.sh [版本号]
# 产物：dist/MoYinPlayer-<版本号>-linux-<架构>.tar.gz
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

export PATH="$HOME/.cargo/bin:$PATH"

VERSION="${1:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)}"
ARCH="$(uname -m)"
BIN_NAME="moban-player"
DIST="$ROOT/dist"
BUNDLE="$DIST/MoYinPlayer-$VERSION-linux-$ARCH"
BIN_DIR="$BUNDLE/bin"
LIB_DIR="$BUNDLE/lib"

echo "==> [1/5] cargo build --release"
cargo build --release --offline

BIN="$ROOT/target/release/$BIN_NAME"
if [ ! -f "$BIN" ]; then
  echo "找不到 release 可执行文件：$BIN" >&2
  exit 1
fi

echo "==> [2/5] 组装 Linux 分发目录"
rm -rf "$BUNDLE"
mkdir -p "$BIN_DIR" "$LIB_DIR"
cp "$BIN" "$BIN_DIR/$BIN_NAME"
chmod 755 "$BIN_DIR/$BIN_NAME"

# 不随包携带 glibc / 动态加载器等基础系统库，避免在目标发行版上无法启动。
is_system_lib() {
  case "$(basename "$1")" in
    linux-vdso.so.*|ld-linux*.so.*|ld-musl*.so.*|libc.so.*|libm.so.*|libdl.so.*|librt.so.*|libpthread.so.*|libresolv.so.*|libutil.so.*) return 0 ;;
  esac
  case "$1" in
    /lib/*|/lib64/*|/usr/lib/*|/usr/lib64/*) return 0 ;;
    *) return 1 ;;
  esac
}

echo "==> [3/5] 收集 FFmpeg 与传递依赖动态库 -> lib/"
if command -v ldd >/dev/null 2>&1; then
  : > "$BUNDLE/.ldd.txt"
  ldd "$BIN" >> "$BUNDLE/.ldd.txt" || true
  while IFS= read -r line; do
    if echo "$line" | grep -q "not found"; then
      echo "错误：缺少动态库依赖：$line" >&2
      cat "$BUNDLE/.ldd.txt" >&2
      exit 1
    fi
    lib="$(echo "$line" | awk '{print $3}')"
    [ -n "$lib" ] || continue
    if is_system_lib "$lib"; then continue; fi
    if [ -f "$lib" ]; then
      cp -L "$lib" "$LIB_DIR/$(basename "$lib")"
    fi
  done < "$BUNDLE/.ldd.txt"
  # 再复制已收集库的传递依赖（ldd 对可执行文件通常已包含，但显式补齐更稳）。
  for so in "$LIB_DIR"/*.so*; do
    [ -f "$so" ] || continue
    ldd "$so" 2>/dev/null | while IFS= read -r line; do
      lib="$(echo "$line" | awk '{print $3}')"
      [ -n "$lib" ] || continue
      if is_system_lib "$lib"; then continue; fi
      if [ -f "$lib" ]; then
        base="$(basename "$lib")"
        [ -f "$LIB_DIR/$base" ] || cp -L "$lib" "$LIB_DIR/$base"
      fi
    done
  done
  rm -f "$BUNDLE/.ldd.txt"
else
  echo "警告：未找到 ldd，跳过动态库收集；请手动确认 FFmpeg 动态库可被加载。" >&2
fi

echo "==> [4/5] 写入启动脚本并配置 rpath"
cat > "$BIN_DIR/moyin" <<'WRAPPER'
#!/bin/sh
SELF="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
export LD_LIBRARY_PATH="$SELF/../lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
exec "$SELF/moban-player" "$@"
WRAPPER
chmod 755 "$BIN_DIR/moyin"

if command -v patchelf >/dev/null 2>&1; then
  patchelf --set-rpath '$ORIGIN/../lib' "$BIN_DIR/$BIN_NAME"
else
  echo "提示：未找到 patchelf，已通过 bin/moyin 设置 LD_LIBRARY_PATH（直接运行 bin/moban-player 时需自行设置 LD_LIBRARY_PATH）。" >&2
fi

ln -sfn "MoYinPlayer-$VERSION-linux-$ARCH" "$DIST/MoYinPlayer-linux-current"

echo "==> [5/5] 压缩分发 tar.gz"
TAR="$DIST/MoYinPlayer-$VERSION-linux-$ARCH.tar.gz"
rm -f "$TAR"
tar -C "$DIST" -czf "$TAR" "MoYinPlayer-$VERSION-linux-$ARCH"

echo
echo "完成："
echo "  目录: $BUNDLE"
echo "  启动: $BIN_DIR/moyin"
echo "  压缩包: $TAR ($(du -h "$TAR" | awk '{print $1}'))"
