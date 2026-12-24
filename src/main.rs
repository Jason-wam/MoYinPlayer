//! 墨映 MOYIN 桌面入口。

/// macOS 开发/直接运行可执行文件时，libmpv 的传递依赖需要能在其所在目录解析。
/// 打包后的 .app 已内置 Frameworks 并改写 rpath，这里跳过；开发目录直接运行时
/// 自动带上 DYLD_LIBRARY_PATH 重新执行自身，避免必须从终端手动设置环境变量。
#[cfg(target_os = "macos")]
fn ensure_mpv_runtime_path() {
    use std::os::unix::process::CommandExt;
    use std::path::PathBuf;
    use std::process::Command;

    if std::env::var_os("MOYIN_LIBMPV_REEXEC").is_some() {
        return;
    }
    let Some(exe) = std::env::current_exe().ok() else {
        return;
    };
    let Some(exe_dir) = exe.parent() else {
        return;
    };

    // 已打包应用：Contents/MacOS/../Frameworks 内已有 libmpv，脚本已处理好 rpath。
    if exe_dir.ends_with("Contents/MacOS")
        && exe_dir
            .parent()
            .is_some_and(|p| p.join("Frameworks/libmpv.2.dylib").is_file())
    {
        return;
    }

    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(path) = std::env::var("MOYIN_LIBMPV_PATH") {
        if let Some(dir) = PathBuf::from(path).parent() {
            dirs.push(dir.to_path_buf());
        }
    }
    if let Some(parent) = exe_dir.parent() {
        dirs.push(parent.join("Frameworks"));
    }
    dirs.push(exe_dir.to_path_buf());
    dirs.push(PathBuf::from("/Applications/IINA.app/Contents/Frameworks"));
    dirs.push(PathBuf::from(
        "/Applications/Jellyfin Desktop.app/Contents/Frameworks",
    ));
    dirs.push(PathBuf::from("/opt/homebrew/opt/mpv/lib"));
    dirs.push(PathBuf::from("/opt/homebrew/lib"));
    dirs.push(PathBuf::from("/usr/local/lib"));

    let Some(runtime_dir) = dirs
        .into_iter()
        .find(|dir| dir.join("libmpv.2.dylib").is_file() || dir.join("libmpv.dylib").is_file())
    else {
        return;
    };

    let runtime = runtime_dir.to_string_lossy().into_owned();
    let existing = std::env::var("DYLD_LIBRARY_PATH").unwrap_or_default();
    let has_dir = existing
        .split(':')
        .any(|item| !item.is_empty() && std::path::Path::new(item) == runtime_dir);
    if has_dir {
        return;
    }
    let joined = if existing.is_empty() {
        runtime.clone()
    } else {
        format!("{runtime}:{existing}")
    };

    eprintln!("墨映：使用 libmpv 运行库目录 {runtime}");
    let err = Command::new(&exe)
        .args(std::env::args_os().skip(1))
        .env("DYLD_LIBRARY_PATH", &joined)
        .env("MOYIN_LIBMPV_REEXEC", "1")
        .exec();
    eprintln!("墨映：无法切换到 libmpv 运行库目录 {runtime}：{err}");
}

fn main() -> eframe::Result {
    #[cfg(target_os = "macos")]
    ensure_mpv_runtime_path();
    moban_player::app::run()
}
