#!/bin/bash
# 墨映 MOYIN · macOS 打包脚本
# 把 cargo 的 release 可执行文件与内嵌 FFmpeg（含传递依赖）动态库打进 墨映.app，
# 修正 install name 为 @executable_path/../Frameworks/... 并做 ad-hoc 签名，最后压缩为 zip。
#
# 用法：scripts/package-macos.sh [版本号]
# 产物：dist/墨映.app、dist/MoYinPlayer-<版本号>-macos-<架构>.zip
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

export PATH="$HOME/.cargo/bin:$PATH"

VERSION="${1:-$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)}"
ARCH="$(uname -m)"
APP_NAME="墨映"
BIN_NAME="moban-player"
DIST="$ROOT/dist"
APP="$DIST/$APP_NAME.app"
CONTENTS="$APP/Contents"
MACOS_DIR="$CONTENTS/MacOS"
FRAMEWORKS="$CONTENTS/Frameworks"
RESOURCES="$CONTENTS/Resources"
FRAMEWORK_RPATH="@executable_path/../Frameworks"

echo "==> [1/6] cargo build --release"
cargo build --release --offline

BIN="$ROOT/target/release/$BIN_NAME"
if [ ! -f "$BIN" ]; then
  echo "找不到 release 可执行文件：$BIN" >&2
  exit 1
fi

echo "==> [2/6] 组装 $APP_NAME.app 骨架"
rm -rf "$APP"
mkdir -p "$MACOS_DIR" "$FRAMEWORKS" "$RESOURCES"
cp "$BIN" "$MACOS_DIR/$BIN_NAME"
chmod 755 "$MACOS_DIR/$BIN_NAME"

if [ -f "$ROOT/assets/AppIcon.icns" ]; then
  cp "$ROOT/assets/AppIcon.icns" "$RESOURCES/AppIcon.icns"
fi

cat > "$CONTENTS/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>$APP_NAME</string>
  <key>CFBundleDisplayName</key><string>$APP_NAME MOYIN</string>
  <key>CFBundleExecutable</key><string>$BIN_NAME</string>
  <key>CFBundleIdentifier</key><string>com.jasonwam.moyin</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$VERSION</string>
  <key>CFBundleVersion</key><string>$VERSION</string>
  <key>CFBundleIconFile</key><string>AppIcon</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSPrincipalClass</key><string>NSApplication</string>
</dict>
</plist>
PLIST

echo "==> [3/6] 递归收集非系统动态库 -> Contents/Frameworks"
is_system_lib() {
  case "$1" in
    /System/*|/usr/lib/*|@rpath/*|@executable_path/*|@loader_path/*) return 0 ;;
    *) return 1 ;;
  esac
}

WORK_TMP="$(mktemp -d)"
trap 'rm -rf "$WORK_TMP"' EXIT
: > "$WORK_TMP/queue"
: > "$WORK_TMP/seen"

seen_has() { grep -qxF "$1" "$WORK_TMP/seen"; }
seen_add() { echo "$1" >> "$WORK_TMP/seen"; }
queue_add() {
  base="$(basename "$1")"
  if ! seen_has "$base"; then
    seen_add "$base"
    echo "$1" >> "$WORK_TMP/queue"
  fi
}

# 把可执行文件里对 Homebrew 等外部路径的依赖换成 Frameworks 内路径
rewrite_binary() {
  local target="$1"
  local dep base
  while IFS= read -r dep; do
    [ -z "$dep" ] && continue
    if is_system_lib "$dep"; then continue; fi
    base="$(basename "$dep")"
    install_name_tool -change "$dep" "$FRAMEWORK_RPATH/$base" "$target" 2>/dev/null || true
  done < <(otool -L "$target" | tail -n +2 | awk '{print $1}')
}

# 广度优先收集可执行文件的全部非系统动态依赖（含传递依赖）
for dep in $(otool -L "$MACOS_DIR/$BIN_NAME" | tail -n +2 | awk '{print $1}'); do
  if ! is_system_lib "$dep"; then queue_add "$dep"; fi
done

while IFS= read -r dep; do
  [ -z "$dep" ] && continue
  base="$(basename "$dep")"
  # 解析符号链接，复制真实文件；目标文件名沿用依赖里引用的名字（如 libavcodec.63.dylib）
  if [ -f "$dep" ]; then SRC="$dep"; else SRC="$(dirname "$dep")/$base"; fi
  if [ ! -f "$SRC" ]; then
    echo "警告：找不到依赖库 $dep" >&2
    continue
  fi
  cp "$SRC" "$FRAMEWORKS/$base"
  chmod u+w "$FRAMEWORKS/$base"
  for sub in $(otool -L "$FRAMEWORKS/$base" | tail -n +2 | awk '{print $1}'); do
    if ! is_system_lib "$sub"; then queue_add "$sub"; fi
  done
done < "$WORK_TMP/queue"

echo "    收集到 $(wc -l < "$WORK_TMP/seen" | tr -d ' ') 个动态库："
for f in "$FRAMEWORKS"/*.dylib; do echo "      - $(basename "$f")"; done

echo "==> [4/6] 修正 install name 与依赖路径"
rewrite_binary "$MACOS_DIR/$BIN_NAME"

for f in "$FRAMEWORKS"/*.dylib; do
  base="$(basename "$f")"
  install_name_tool -id "$FRAMEWORK_RPATH/$base" "$f" 2>/dev/null || true
  # 自身依赖里可能同时出现 /opt/homebrew/... 与 /opt/homebrew/Cellar/...，全部改写
  while IFS= read -r dep; do
    [ -z "$dep" ] && continue
    if is_system_lib "$dep"; then continue; fi
    depbase="$(basename "$dep")"
    install_name_tool -change "$dep" "$FRAMEWORK_RPATH/$depbase" "$f" 2>/dev/null || true
  done < <(otool -L "$f" | tail -n +2 | awk '{print $1}')
done

echo "==> [4/6] 校验依赖路径"
bad_refs=0
for target in "$MACOS_DIR/$BIN_NAME" "$FRAMEWORKS"/*.dylib; do
  while IFS= read -r dep; do
    [ -z "$dep" ] && continue
    if ! is_system_lib "$dep"; then
      echo "错误：$target 仍引用外部动态库 $dep" >&2
      bad_refs=1
    fi
  done < <(otool -L "$target" | tail -n +2 | awk '{print $1}')
done
if [ "$bad_refs" -ne 0 ]; then
  exit 1
fi

echo "==> [5/6] ad-hoc 签名"
for f in "$FRAMEWORKS"/*.dylib; do
  codesign --force --sign - --timestamp=none "$f" >/dev/null
done
codesign --force --sign - --timestamp=none "$MACOS_DIR/$BIN_NAME" >/dev/null
codesign --force --sign - --timestamp=none "$APP" >/dev/null
codesign --verify --verbose=2 "$APP" 2>&1 | sed 's/^/    /'

echo "==> [6/6] 压缩分发 zip"
ZIP="$DIST/MoYinPlayer-$VERSION-macos-$ARCH.zip"
rm -f "$ZIP"
(cd "$DIST" && ditto -c -k --keepParent "$APP_NAME.app" "$ZIP")

echo
echo "完成："
echo "  App: $APP"
echo "  Zip: $ZIP ($(du -h "$ZIP" | awk '{print $1}'))"