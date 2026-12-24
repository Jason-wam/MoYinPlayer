#!/bin/bash
# 墨映 MOYIN · macOS 打包脚本
# 把 cargo 的 release 可执行文件与 libmpv 运行时（含 FFmpeg 等传递依赖）打进 墨映.app，
# 修正 install name / rpath 为应用内 Frameworks 相对路径并做 ad-hoc 签名，最后压缩为 zip。
#
# libmpv 运行时来源：优先 MOYIN_LIBMPV_FRAMEWORKS 环境变量，其次本机 IINA.app 的
# Contents/Frameworks，再次 Homebrew 的 libmpv 目录。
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

# 红果短剧匿名辅助程序：随应用放在 MacOS 同目录（运行时按可执行文件同目录查找）。
if [ -f "$ROOT/assets/ohg" ]; then
  cp "$ROOT/assets/ohg" "$MACOS_DIR/ohg"
  chmod 755 "$MACOS_DIR/ohg"
  if [ -f "$ROOT/assets/ohg-LICENSE" ]; then
    cp "$ROOT/assets/ohg-LICENSE" "$RESOURCES/ohg-LICENSE"
  fi
fi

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

echo "==> [3/6] 复制 libmpv 运行时 -> Contents/Frameworks"

LIBMPV_FRAMEWORKS="${MOYIN_LIBMPV_FRAMEWORKS:-}"
if [ -z "$LIBMPV_FRAMEWORKS" ]; then
  for candidate in \
    "/Applications/IINA.app/Contents/Frameworks" \
    "/Applications/Jellyfin Desktop.app/Contents/Frameworks" \
    "/opt/homebrew/opt/mpv/lib" \
    "/opt/homebrew/lib" \
    "/usr/local/lib"; do
    if [ -f "$candidate/libmpv.2.dylib" ] || [ -f "$candidate/libmpv.dylib" ]; then
      LIBMPV_FRAMEWORKS="$candidate"
      break
    fi
  done
fi
if [ -z "$LIBMPV_FRAMEWORKS" ] || [ ! -d "$LIBMPV_FRAMEWORKS" ]; then
  echo "找不到 libmpv 运行时目录（可设置 MOYIN_LIBMPV_FRAMEWORKS 指向含 libmpv.2.dylib 的目录）" >&2
  exit 1
fi
echo "    使用 libmpv 运行时：$LIBMPV_FRAMEWORKS"

copied_dylibs=0
for src in "$LIBMPV_FRAMEWORKS"/*.dylib; do
  [ -f "$src" ] || continue
  base="$(basename "$src")"
  cp "$src" "$FRAMEWORKS/$base"
  chmod u+w "$FRAMEWORKS/$base"
  archs="$(lipo -archs "$FRAMEWORKS/$base" 2>/dev/null || true)"
  if echo "$archs" | grep -qw "$ARCH" && [ "$(echo "$archs" | wc -w | tr -d ' ')" -gt 1 ]; then
    lipo -thin "$ARCH" "$FRAMEWORKS/$base" -output "$FRAMEWORKS/$base.thin"
    mv "$FRAMEWORKS/$base.thin" "$FRAMEWORKS/$base"
  fi
  copied_dylibs=$((copied_dylibs + 1))
done
if [ ! -f "$FRAMEWORKS/libmpv.2.dylib" ] && [ ! -f "$FRAMEWORKS/libmpv.dylib" ]; then
  echo "错误：$LIBMPV_FRAMEWORKS 中缺少 libmpv.2.dylib / libmpv.dylib" >&2
  exit 1
fi
echo "    已复制 $copied_dylibs 个动态库"
if [ -f "$LIBMPV_FRAMEWORKS/../Resources/Credits.rtf" ]; then
  cp "$LIBMPV_FRAMEWORKS/../Resources/Credits.rtf" "$RESOURCES/ThirdPartyCredits.rtf"
fi

echo "    补充可执行文件的其它非系统动态库依赖"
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

echo "==> [4/6] 修正 install name 与 rpath"
rewrite_binary "$MACOS_DIR/$BIN_NAME"
# 让 dlopen 的 libmpv 及其 @rpath 依赖都解析到应用内的 Frameworks
install_name_tool -add_rpath "$FRAMEWORK_RPATH" "$MACOS_DIR/$BIN_NAME" 2>/dev/null || true

for f in "$FRAMEWORKS"/*.dylib; do
  base="$(basename "$f")"
  install_name_tool -id "$FRAMEWORK_RPATH/$base" "$f" 2>/dev/null || true
  install_name_tool -add_rpath "@loader_path" "$f" 2>/dev/null || true
  # 自身依赖里可能同时出现 /opt/homebrew/... 与 /opt/homebrew/Cellar/...，全部改写
  while IFS= read -r dep; do
    [ -z "$dep" ] && continue
    case "$dep" in
      @rpath/*|@loader_path/*) continue ;;
    esac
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
    case "$dep" in
      @rpath/*)
        depbase="$(basename "$dep")"
        if [ ! -f "$FRAMEWORKS/$depbase" ]; then
          echo "错误：$target 依赖的 $dep 不在 Frameworks 中" >&2
          bad_refs=1
        fi
        continue
        ;;
      @loader_path/*)
        depbase="$(basename "$dep")"
        if [ ! -f "$FRAMEWORKS/$depbase" ]; then
          echo "错误：$target 依赖的 $dep 不在 Frameworks 中" >&2
          bad_refs=1
        fi
        continue
        ;;
    esac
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
if [ -f "$MACOS_DIR/ohg" ]; then
  codesign --force --sign - --timestamp=none "$MACOS_DIR/ohg" >/dev/null
fi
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