# 墨映 MOYIN · MoBan Player

Rust 编写的跨平台桌面视频播放器。界面基于 eframe/egui 自绘，媒体内核将以内嵌 FFmpeg 动态库的方式随客户端分发（不调用 `ffmpeg` / `ffprobe` 命令行）。

当前进度：**S1–S5 UI 原型、M2 真实本地扫描 + 内嵌 FFmpeg 解码播放、P1 片库插件框架与来源管理 UI、P2 远程播放底座与本地持久化、P3 Jellyfin 真实连接与直连播放、P3.1 Jellyfin 完整片库（分页拉取 + 媒体库分类 + 文件夹浏览）与左栏对齐 / 播放徽章 / 队列封面圆角体验调整、P4 Emby 连接配置、片库拉取与直连播放、P5 Bilibili 扫码登录与个人片库全部完成（2026-12-22，12 项）**。客户端可以扫描本机文件夹并真实播放本地视频（画面 + 声音 + 字幕），也可以用内嵌 FFmpeg 直接播放 HTTP(S) / RTSP / RTMP 网络串流；Jellyfin 来源已支持填写服务器地址与账号密码 / API Key、先拉取媒体库分类，进入文件夹时再按需分页加载子项（最多 500 页）并下载该批最多 48 张海报（无海报使用统一占位图）、按分类逐级浏览并搜索、重启恢复并携带令牌直连播放。Emby 来源已同样支持填写服务器地址与账号密码 / API Key、自动补全 `/emby` 前缀、按需加载媒体库分类与文件夹、直连播放并重启恢复（与 Jellyfin 使用同一套配置模态与协议实现，凭据 / 缓存 / 海报独立存放）。Bilibili 来源已支持扫码登录：打开登录对话框展示二维码，轮询扫码状态，确认后同步稍后再看与收藏夹（最多 8 个收藏夹、48 张封面）、映射为真实片库条目并在重启后恢复；Cookie 写入 `credentials.json` 槽位 `bilibili:default`（0600），片库缓存 `bilibili_library.json`、海报 `bilibili-posters/`，与 Jellyfin / Emby 完全独立；Bilibili 视频直链播放将在 P6 接入。下一步推荐 **P6 B 站直连播放与剩余体验增强**，等待确认。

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

## 运行

```bash
# macOS 开发环境：需安装 Homebrew FFmpeg（提供头文件与动态库）；.cargo/config.toml 已设置 FFMPEG_DIR=/opt/homebrew
cargo run --offline
```

会打开 1440×900（最小 960×640）的「墨映 MOYIN · 本地视频播放器」窗口。未扫描时展示内置演示片库（《雾港》等 8 部 mock 影片，便于离线预览 UI）；点击左下角「导入文件夹」选择本地视频文件夹后，片库、队列、缩略图、时长与规格改为真实扫描结果，点击任意影片即可用内嵌 FFmpeg 真实播放。

- 支持格式：mp4 / m4v / mkv / mov / avi / webm / flv / ts / m2ts / wmv / mpg / mpeg / 3gp / ogv。
- 播放链路：打开 → 播放 / 暂停 → 进度拖动 seek → ±10 秒 → 倍速 → 切音轨 / 字幕 → 上一部 / 下一部；外挂同名 `.srt` 字幕自动加载。
- 网络串流：内嵌 FFmpeg 可直接打开 `http://`、`https://`、`rtsp://`、`rtmp://` 地址并支持播放 / 暂停 / seek（服务器需支持 Range；带自定义请求头与 15s 超时的远程打开底座已为 Jellyfin / Emby 接入准备好）。
- 配置持久化：`state.json` 保存在平台配置目录（macOS `~/Library/Application Support/MoBanPlayer`、Windows `%APPDATA%\MoBanPlayer`、Linux `$XDG_CONFIG_HOME/moban-player` 或 `~/.config/moban-player`），采用临时文件 + rename 原子写入；保存当前来源、插件启停、4 项设置、音量 / 静音 / 倍速、当前影片、逐片进度、收藏、书签与最近扫描目录；重启恢复来源与偏好，本地来源且最近扫描目录仍存在时自动重扫；文件损坏或版本不支持时回退默认并 Toast 提示，不会崩溃。
- 片库来源：左栏「片库来源」可在本地 / Jellyfin / Emby / Bilibili 间切换，点「管理」打开「片库插件」面板启用 / 停用在线插件。Jellyfin 已接入真实连接：点「配置连接」打开配置模态，填写服务器地址与用户名 / 密码（或切换 API Key），「测试并同步」后先拉取媒体库分类与前 48 部示例影片，进入文件夹时按需分页加载子项并下载该批最多 48 张海报（无海报的视频进入文件夹后由内嵌 FFmpeg 从流地址后台抽首帧作为封面，跳过黑场；抽帧失败时显示统一占位封面）并切到 Jellyfin 真实来源，影片由内嵌 FFmpeg 携带 `X-Emby-Token` 直连播放；片库 Overlay 支持按媒体库分类逐级浏览文件夹 / 剧集 / 季 / 合集，带面包屑、返回按钮与搜索（有关键词时优先搜索）；支持刷新同步、清除连接与重启后从缓存恢复。令牌只写入配置目录下的独立 `credentials.json`（Unix 0600，不写入 `state.json`），片库缓存为 `jellyfin_library.json` 与 `jellyfin-posters/`。Emby 已接入真实连接：点「配置连接」打开同一套模态（标题与占位文案自动切换为 Emby），填写服务器地址（只填 `http://host:8096` 时自动补 `/emby` 前缀）与用户名 / 密码或 API Key，连接后按需加载并直连播放；凭据槽位 `emby:default`、缓存 `emby_library.json`、海报 `emby-posters/`，与 Jellyfin 完全独立。Bilibili 已接入真实扫码登录：在插件面板点「扫码登录」打开登录模态（与 Jellyfin / Emby 连接配置互斥），用哔哩哔哩客户端扫码并在手机上确认后自动同步「稍后再看」（进入待看清单）与个人收藏夹（`genre = 收藏夹 · 文件夹名`），失败可刷新二维码重试；已登录后可「同步片库」或「退出登录」；影片 `path` 暂为视频页地址，直链播放将在 P6 接入（当前点击播放会提示）。
- 验收 / 调试环境变量：`SHUTTER_CONFIG_DIR=<目录>` 覆盖配置目录；`SHUTTER_SCAN_DIR=<目录>` 启动时自动扫描该目录；`SHUTTER_REMOTE_URL=<URL>` 启动时连接网络串流；`SHUTTER_JELLYFIN_SERVER=<URL>` 搭配 `SHUTTER_JELLYFIN_USERNAME` + `SHUTTER_JELLYFIN_PASSWORD`（或 `SHUTTER_JELLYFIN_API_KEY`）启动时自动连接并同步 Jellyfin 片库、切到 Jellyfin 来源；再加 `SHUTTER_AUTOPLAY=1` 在扫描、串流或 Jellyfin 同步完成后自动播放第一部；`SHUTTER_EMBY_SERVER=<URL>` 搭配 `SHUTTER_EMBY_USERNAME` + `SHUTTER_EMBY_PASSWORD`（或 `SHUTTER_EMBY_API_KEY`）自动连接并同步 Emby 片库、切到 Emby 来源；`SHUTTER_BILIBILI_COOKIE="SESSDATA=...; bili_jct=...; DedeUserID=..."` 启动时自动同步 Bilibili 个人片库并切换来源（`SHUTTER_BILIBILI_API_BASE` / `SHUTTER_BILIBILI_PASSPORT_BASE` 可指向本机 Mock 服务）。

当前已知限制：倍速通过音频重采样实现（会变调）；音频设备不可用时自动回退静音 + 墙上时钟；字幕仅支持外挂 UTF-8 `.srt`（不含内嵌字幕流 / ASS 样式）；不生成自定义缩略图（使用首帧）；未做硬解 / 色彩管理 / 杜比视界；网络串流目前仅有环境变量验收入口，主界面输入框留待后续；Jellyfin 进入文件夹时按需加载并缓存；每批最多下载 48 张海报，其他没有海报的视频会在后台用内嵌 FFmpeg 带令牌从视频流抽首帧（跳过片头黑场/纯色帧）并持久化为封面，失败或未抽到前显示统一占位图、始终 `static` 直连不转码、缓存需手动点击「同步片库」刷新，凭据为 0600 普通文件而非系统钥匙串；真实外部 Jellyfin 服务器与 HTTPS 证书尚未实测（已通过本地 Mock HTTP 服务验证）；Bilibili 直链播放（playurl 解析与 Referer/UA 请求头）留待 P6；既有 `s5_responsive` 窄屏测试失败待 P6 修复；macOS 开发机依赖 `/opt/homebrew/lib`，随包分发 FFmpeg 动态库（Windows `.dll` / Linux `.so` / macOS `.dylib`）留给 M3 打包。

## 打包（macOS）

```bash
./scripts/package-macos.sh            # 产物：dist/墨映.app 与 dist/MoYinPlayer-<版本>-macos-<架构>.zip
```

脚本会执行 `cargo build --release`，把可执行文件与递归收集的 FFmpeg 动态库（含传递依赖，共 16 个 dylib）放入 `墨映.app/Contents/{MacOS,Frameworks}`，用 `install_name_tool` 把依赖改写为 `@executable_path/../Frameworks/...`，并做 ad-hoc 签名；应用图标位于 `assets/AppIcon.icns`，全部剧照 / 图标 / 字体资源均已编译进二进制，`.app` 不依赖本机 Homebrew。

## 检查

```bash
cargo fmt --check
cargo clippy --offline --all-targets -- -D warnings
cargo test --offline
```

## 目录

```text
assets/films/           8 部虚构影片的概念剧照（1600×900 JPG）+ placeholder.jpg 统一占位封面
assets/icons/           27 枚 Phosphor SVG 图标（白色填充，运行时 tint）
assets/fonts/           Noto Sans SC 与 JetBrains Mono 字体及 OFL 许可
docs/                   开发文档、任务清单与验收截图
src/main.rs             程序入口
src/app.rs              窗口选项、eframe::App、引擎/扫描/串流线程接线、配置加载与防抖保存、字幕同步、验收环境变量
src/theme.rs            MOYIN 色彩令牌、圆角、字体族注册与安装
src/icons.rs            图标枚举、SVG 映射与绘制
src/assets.rs           剧照/环境光/图标纹理、真实片库动态缩略图与实时画面帧纹理
src/model/              运行期片库（演示数据回退）、片库分类搜索、片库来源插件注册表、Jellyfin 凭据与片库缓存（jellyfin.rs）、播放状态、配置持久化（config.rs）
src/media/              媒体层：jellyfin（Jellyfin HTTP 协议、分页片库拉取、媒体树节点与海报下载）、source（本地/远程媒体来源与 FFmpeg 网络打开）、probe（libav* 探测）、scan（递归扫描/网络串流）、srt（字幕）、engine（解码/音频/时钟）
src/ui/                 背景环境光与三栏界面（左栏 / 中栏 / 右栏）、片库搜索 Overlay、片库插件面板与 Jellyfin 连接配置模态
.cargo/config.toml      开发期 FFMPEG_DIR（指向本机 FFmpeg 安装目录）
tests/s1_static.rs      S1 模型、布局几何与无头渲染测试
tests/s2_playback.rs    S2 播放控制模型与无头合成输入链路测试
tests/s3_tools.rs       S3 浮层、收藏/书签、沉浸、Toast 与快捷键测试
tests/s4_library.rs     S4 片库 Overlay、搜索过滤、键盘导航与焦点保护测试
tests/s5_responsive.rs  S5 右栏信息页、标签页切换、单栏折叠与整页/队列滚动测试
tests/m2_media.rs       M2 媒体层测试（探测 / 递归扫描 / 引擎播放暂停 seek 倍速 切音轨 片尾 / 错误 / 字幕）
tests/m2_real_ui.rs     M2 真实片库无头 UI 测试（动态浮层、队列、搜索、元数据）
tests/p1_plugins.rs     P1 片库插件注册表、来源切换与插件面板无头 UI 测试
tests/p2_config.rs      P2 配置持久化、原子写、损坏回退与播放状态捕获/恢复测试
tests/p2_remote.rs      P2 远程媒体底座测试（本地 Range HTTP 服务、请求头、远程播放/暂停/seek、失败/超时/取消、网络串流 UI 文案）
tests/p4_emby.rs        P4 Emby 测试（Mock Emby HTTP 服务、/emby 前缀与 Emby 认证方案、Jellyfin/Emby 运行期与缓存隔离、对话框与渲染）
tests/p5_bilibili.rs    P5 Bilibili 测试（Mock Bilibili 服务、扫码全状态与 Cookie 解析、稍后再看 / 收藏夹、凭据与缓存隔离、对话框与无头渲染）
tests/p3_jellyfin.rs    P3 / P3.1 Jellyfin 测试（Mock Jellyfin HTTP 服务、鉴权/API Key/错误、凭据 0600 与缓存恢复、配置对话框、真实片库 UI、分页与媒体树、分类/文件夹浏览闭环、带鉴权头直连播放/seek）
```

字体均为 SIL Open Font License 1.1，许可文本随字体存放在 `assets/fonts/`。