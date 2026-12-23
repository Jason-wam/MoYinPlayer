# 墨映 MOYIN · MoBan Player

Rust 编写的跨平台桌面视频播放器。界面基于 eframe/egui 自绘，媒体内核以内嵌 FFmpeg 动态库的方式随客户端分发（不调用 `ffmpeg` / `ffprobe` 命令行）。

当前进度：**S1–S5 UI、M2 本地扫描 + 内嵌 FFmpeg 解码播放、P1–P12 插件与播放体验、全屏播放、M3 跨平台打包脚本全部完成（2026-12-23）**。客户端支持：

- **本地片库**：递归扫描视频文件夹，内嵌 FFmpeg 播放画面 / 声音 / 多音轨 / 外挂 `.srt` 字幕 / 外挂 XML 弹幕，支持网络串流（HTTP(S) / RTSP / RTMP）。
- **Jellyfin / Emby**：账号密码或 API Key 连接、按需分页加载媒体库分类与文件夹树、按需海报 / 首帧封面、直连播放与重启恢复（凭据 / 缓存 / 海报各自独立，凭据写入 0600 的 `credentials.json`）。
- **Bilibili**：扫码登录后同步「稍后再看」与收藏夹；片库浏览器提供推荐 / 20 个分区 / 全站搜索 / 观看历史；`view + playurl` 解析 MP4 直链并自动附带 `Referer` 与浏览器 UA，清晰度自动回退并带备份线路回退；支持弹幕（在线分段拉取与本地 XML）、合集选集、播放进度心跳上报。
- **抖音**：Cookie 登录（独立 560×420 模态），推荐 / 搜索 / 观看历史 / 收藏按需分页，直链解析与缓存、弹幕、合集选集与进度上报；内置纯 Rust 签名实现与匿名推荐流。
- **SMB / 局域网共享**：多设备 / 多共享管理模态，macOS `mount_smbfs` 挂载（Windows `net use`，Linux 提示手动挂载），聚合扫描并进入片库浏览器。
- **片库浏览器与播放体验**：宽屏「左侧来源导航 + 响应式封面网格 + 右侧详情」/ 窄屏紧凑列表；放映队列续播与合集自动连播；图片异步解码与 LRU 纹理缓存；原生全屏播放（`F` / 右下角按钮 / `Esc` 退出）；Jellyfin / Emby / Bilibili / 抖音 / SMB 六来源插件面板。
- **打包**：macOS `scripts/package-macos.sh` 生成独立 `.app` 与 zip（已验证不依赖本机 Homebrew）；另提供 `scripts/package-linux.sh` 与 `scripts/package-windows.ps1`（Windows / Linux 实机待验证）。

下一步推荐：**Windows / Linux 实机打包验证**（等待确认）。

- 开发文档：[`docs/开发文档.md`](docs/开发文档.md)
- 任务清单：[`docs/任务清单.md`](docs/任务清单.md)
- S1 验收截图：[`docs/验收截图/S1-光闸首屏-1440x900.png`](docs/验收截图/S1-光闸首屏-1440x900.png)
- S2 验收截图：[`docs/验收截图/S2-真实窗口-1440x900.png`](docs/验收截图/S2-真实窗口-1440x900.png)
- S3 验收截图：[音轨/字幕浮层](docs/验收截图/S3-音轨字幕浮层-1440x900.png) · [播放设置浮层](docs/验收截图/S3-播放设置浮层-1440x900.png) · [沉浸模式](docs/验收截图/S3-沉浸模式-1440x900.png)
- S4 验收截图：[片库 Overlay](docs/验收截图/S4-片库Overlay-1440x900.png) · [实时搜索](docs/验收截图/S4-实时搜索-1440x900.png)
- S5 验收截图：[本片信息 1440×900](docs/验收截图/S5-本片信息-1440x900.png) · [单栏首屏 960×640](docs/验收截图/S5-单栏首屏-960x640.png) · [单栏队列 960×640](docs/验收截图/S5-单栏队列-960x640.png)
- M2 验收截图：[真实播放 1440×900](docs/验收截图/M2-真实播放-1440x900.png)
- P1 验收截图：[片库插件面板 1440×900](docs/验收截图/P1-插件面板-1440x900.png) · [Jellyfin 来源](docs/验收截图/P1-Jellyfin来源-1440x900.png)
- P2 验收截图：[配置恢复 1440×900](docs/验收截图/P2-配置恢复-1440x900.png) · [网络串流播放 1440×900](docs/验收截图/P2-网络串流播放-1440x900.png)
- P3 验收截图：[Jellyfin 真实片库 1440×900](docs/验收截图/P3-Jellyfin片库-1440x900.png) · [Jellyfin 直连播放 1440×900](docs/验收截图/P3-Jellyfin直连播放-1440x900.png)
- P3.1 验收截图：[主界面 · 左栏对齐 1440×900](docs/验收截图/P31-主界面-左栏对齐-1440x900.png) · [片库分类 1440×900](docs/验收截图/P31-Jellyfin片库分类-1440x900.png) · [文件夹浏览 1440×900](docs/验收截图/P31-Jellyfin文件夹浏览-1440x900.png) · [剧集列表 1440×900](docs/验收截图/P31-Jellyfin剧集列表-1440x900.png)
- P7 / P8 / P9 / P10 验收截图：[B 站弹幕播放](docs/验收截图/P7-弹幕播放-1440x900.png) · [本地 XML 弹幕](docs/验收截图/P7-本地XML弹幕-1440x900.png) · [抖音推荐片库](docs/验收截图/P8-抖音推荐片库-1440x900.png) · [宽屏片库浏览器](docs/验收截图/P9-片库浏览器-1440x900.png) · [SMB 共享管理](docs/验收截图/P10-SMB管理-1440x932.png) · [SMB 片库共享浏览](docs/验收截图/P10-SMB片库共享浏览-1440x932.png)

## 运行

```bash
# macOS 开发环境：需安装 Homebrew FFmpeg（提供头文件与动态库）；.cargo/config.toml 已设置 FFMPEG_DIR=/opt/homebrew
cargo run --offline
```

会打开 1440×900（最小 960×640）的「墨映 MOYIN · 本地视频播放器」窗口。未扫描时展示内置演示片库（《雾港》等 8 部 mock 影片，便于离线预览 UI）；点击左下角「导入文件夹」选择本地视频文件夹后，片库、队列、缩略图、时长与规格改为真实扫描结果，点击任意影片即可用内嵌 FFmpeg 真实播放。

- 支持格式：mp4 / m4v / mkv / mov / avi / webm / flv / ts / m2ts / wmv / mpg / mpeg / 3gp / ogv。
- 播放链路：打开 → 播放 / 暂停 → 进度拖动 seek → ±10 秒 → 倍速 → 切音轨 / 字幕 → 上一部 / 下一部；外挂同名 `.srt` 字幕自动加载；支持全屏播放、放映队列续播与合集自动连播。
- 网络串流：内嵌 FFmpeg 可直接打开 `http://`、`https://`、`rtsp://`、`rtmp://` 地址并支持播放 / 暂停 / seek（服务器需支持 Range；带自定义请求头、自定义 User-Agent 与 15s 超时的远程打开底座供 Jellyfin / Emby / Bilibili / 抖音复用）。
- 配置持久化：`state.json` 保存在平台配置目录（macOS `~/Library/Application Support/MoBanPlayer`、Windows `%APPDATA%\MoBanPlayer`、Linux `$XDG_CONFIG_HOME/moban-player` 或 `~/.config/moban-player`），采用临时文件 + rename 原子写入；保存当前来源、插件启停、设置、音量 / 静音 / 倍速、逐片进度、收藏、书签、弹幕偏好、来源登录偏好与最近扫描目录；重启恢复来源与偏好，损坏或版本不支持时回退默认并 Toast 提示。
- 片库来源：左栏「片库来源」可在本地 / Jellyfin / Emby / Bilibili / 抖音 / SMB 间切换，点「管理」打开「片库插件」面板启用 / 停用或配置来源。Jellyfin / Emby 支持连接配置、分页媒体树、按需加载子项与抽帧封面、直连播放；Bilibili 支持扫码登录、稍后再看 / 收藏夹、推荐 / 分区 / 搜索 / 历史、直链播放与弹幕；抖音支持 Cookie 登录、推荐 / 搜索 / 历史 / 收藏、直链播放与弹幕；SMB 支持多共享管理、系统挂载与聚合扫描。凭据均只写入配置目录下的独立 `credentials.json`（Unix 0600，不写入 `state.json`），各来源缓存与海报目录独立。
- 验收 / 调试环境变量：`SHUTTER_CONFIG_DIR=<目录>` 覆盖配置目录；`SHUTTER_SCAN_DIR=<目录>` 启动自动扫描；`SHUTTER_REMOTE_URL=<URL>` 启动连接网络串流；`SHUTTER_JELLYFIN_SERVER=` / `SHUTTER_EMBY_SERVER=` 搭配账号密码或 API Key 自动连接同步；`SHUTTER_BILIBILI_COOKIE="SESSDATA=...; bili_jct=...; DedeUserID=..."` 自动同步 B 站个人片库；`SHUTTER_BILIBILI_API_BASE` / `SHUTTER_BILIBILI_PASSPORT_BASE` 可指向 Mock 服务；`SHUTTER_SMB_SETUP=1` 打开 SMB 共享管理模态；`SHUTTER_AUTOPLAY=1` 在同步后自动播放第一部。

当前已知限制：倍速通过音频重采样实现（会变调）；音频设备不可用时自动回退静音 + 墙上时钟；本地字幕仅支持外挂 UTF-8 `.srt`；弹幕仅支持 B 站在线弹幕与本地 UTF-8 / lossy XML（不含压缩 / GBK XML）；直播、番剧与内嵌字幕流 / ASS 样式未支持；未做硬解 / 色彩管理 / 杜比视界；Jellyfin / Emby 始终 `static` 直连不转码，每批最多下载 48 张海报，其余在后台抽首帧并持久化，缓存需手动「同步片库」刷新；B 站个人片库为一次性同步，播放进度心跳未在真实账号写入验证；抖音真实账号下的搜索 / 历史 / 收藏 / 进度上报尚未实测；SMB 未连接真实局域网共享验证，Linux 仅提示手动挂载；Windows / Linux 打包脚本尚未在对应实机运行；macOS 仅做 ad-hoc 签名，未做 Developer ID 公证。

## 打包

```bash
# macOS：产物 dist/墨映.app 与 dist/MoYinPlayer-<版本>-macos-<架构>.zip
./scripts/package-macos.sh
```

macOS 脚本会执行 `cargo build --release`，把可执行文件与递归收集的 FFmpeg 动态库（含传递依赖）放入 `墨映.app/Contents/{MacOS,Frameworks}`，用 `install_name_tool` 改写为 `@executable_path/../Frameworks/...` 并校验无外部动态库残留，再做 ad-hoc 签名；应用图标位于 `assets/AppIcon.icns`，剧照 / 图标 / 字体资源已编译进二进制，`.app` 不依赖本机 Homebrew。

```bash
# Linux（需在 Linux 主机执行）：收集非 glibc 动态库，输出 tar.gz 与 bin/moyin 包装器
./scripts/package-linux.sh

# Windows（需在 Windows PowerShell 执行）：收集 FFmpeg 与同目录 DLL，校验必需库并输出 zip
pwsh ./scripts/package-windows.ps1
```

Windows / Linux 脚本尚未在对应实机执行，属于下一阶段验证项。

## 检查

```bash
cargo fmt --check
cargo clippy --offline --all-targets -- -D warnings
cargo test --offline --lib --tests
```

当前测试：**161 passed / 2 ignored**（两项真实网络手调用例默认忽略；`cargo test --offline` 的 doctest 阶段需要本机安装 `rustdoc`）。

## 目录

```text
assets/films/           8 部虚构影片概念剧照 + placeholder.jpg 统一占位封面
assets/icons/           27 枚 Phosphor SVG 图标
assets/fonts/           Noto Sans SC 与 JetBrains Mono 字体及 OFL 许可
docs/                   开发文档、任务清单与验收截图
scripts/                跨平台打包脚本（package-macos.sh / package-linux.sh / package-windows.ps1）
src/app.rs              窗口、eframe::App、引擎 / 扫描 / 各来源后台任务接线、配置保存与验收环境变量
src/theme.rs            颜色令牌、圆角、字体族注册与安装
src/icons.rs            图标枚举、SVG 映射与绘制
src/assets.rs           静态资源纹理、图片异步解码管线、动态缩略图与实时画面帧纹理
src/model/              片库与播放状态：film / library / playback / config / plugin / jellyfin / bilibili / douyin / smb / danmaku / collection
src/media/              协议与内核：jellyfin / bilibili / douyin / douyin_sign / danmaku / smb / source / probe / scan / srt / engine
src/ui/                 主界面三栏 / 全屏、片库浏览器、插件面板、Jellyfin / Bilibili / 抖音 / SMB 模态、弹幕渲染
tests/                  无头 UI 测试与 Mock HTTP 协议测试（s1–s5、m2、p1–p12、p10_loading 等）
```

测试清单（`tests/`）：

```text
s1_static / s2_playback / s3_tools / s4_library / s5_responsive
m2_media / m2_real_ui / p1_plugins / p2_config / p2_remote / p3_jellyfin / p4_emby / p5_bilibili
p6_bilibili / p7_danmaku / p7_danmaku_settings / p8_douyin / p8_douyin_live(ignored) / p9_smb
p10_loading / p11_playlist_collection
```

字体均为 SIL Open Font License 1.1，许可文本随字体存放在 `assets/fonts/`。