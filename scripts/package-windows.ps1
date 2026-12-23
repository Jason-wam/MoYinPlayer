# 墨映 MOYIN · Windows 打包脚本
# 把 cargo release 可执行文件与 FFmpeg 动态库（含同目录传递依赖 DLL）打进独立目录并压缩为 zip。
# 用法: powershell -ExecutionPolicy Bypass -File scripts\package-windows.ps1 [版本号]
# 产物: dist\MoYinPlayer-<版本号>-windows-<架构>\ 与对应 zip
param([string]$Version = "")

$ErrorActionPreference = "Stop"
$Root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location $Root

if ([string]::IsNullOrWhiteSpace($Version)) {
  $line = Get-Content (Join-Path $Root "Cargo.toml") | Where-Object { $_ -match '^version\s*=\s*"([^"]+)"' } | Select-Object -First 1
  if ($line -match '^version\s*=\s*"([^"]+)"') { $Version = $matches[1] } else { throw "无法从 Cargo.toml 读取版本号" }
}
$Arch = if ([System.Environment]::Is64BitOperatingSystem) { "x64" } else { "x86" }
$BinName = "moban-player.exe"
$Dist = Join-Path $Root "dist"
$BundleName = "MoYinPlayer-$Version-windows-$Arch"
$Bundle = Join-Path $Dist $BundleName

Write-Host "==> [1/6] cargo build --release"
& cargo build --release --offline
if ($LASTEXITCODE -ne 0) { throw "cargo build 失败" }

$Bin = Join-Path $Root "target\release\$BinName"
if (-not (Test-Path $Bin)) { throw "找不到 release 可执行文件：$Bin" }

Write-Host "==> [2/6] 组装 Windows 分发目录"
if (Test-Path $Bundle) { Remove-Item -Recurse -Force $Bundle }
New-Item -ItemType Directory -Path $Bundle | Out-Null
Copy-Item $Bin (Join-Path $Bundle $BinName)

Write-Host "==> [3/6] 收集 FFmpeg 与传递依赖 DLL"
$DllSources = New-Object System.Collections.Generic.List[string]
if ($env:FFMPEG_DIR) {
  $candidate = Join-Path $env:FFMPEG_DIR "bin"
  if (Test-Path $candidate) { $DllSources.Add($candidate) }
}
$ffmpegCmd = Get-Command ffmpeg.exe -ErrorAction SilentlyContinue
if ($ffmpegCmd) { $DllSources.Add((Split-Path $ffmpegCmd.Source -Parent)) }
foreach ($dir in @("C:\ffmpeg\bin", "C:\ProgramData\chocolatey\bin")) {
  if ((Test-Path $dir) -and -not ($DllSources -contains $dir)) { $DllSources.Add($dir) }
}

$Required = @("avformat", "avcodec", "avutil", "swscale", "swresample")
$Copied = New-Object System.Collections.Generic.HashSet[string]
foreach ($dir in $DllSources) {
  if (-not (Test-Path $dir)) { continue }
  # FFmpeg 官方 dev 包的 bin 目录通常同时带有其依赖的 DLL；全部复制到 exe 同目录。
  foreach ($dll in (Get-ChildItem -Path $dir -Filter "*.dll" -File -ErrorAction SilentlyContinue)) {
    $dest = Join-Path $Bundle $dll.Name
    if (-not (Test-Path $dest)) { Copy-Item $dll.FullName $dest }
    [void]$Copied.Add($dll.Name)
  }
}

$missing = @()
foreach ($name in $Required) {
  $hit = $Copied | Where-Object { $_ -like "$name-*.dll" -or $_ -like "$name*.dll" } | Select-Object -First 1
  if (-not $hit) { $missing += $name }
}
if ($missing.Count -gt 0) {
  # 也检查 cargo 构建目录中是否有被复制到附近的可再分发 DLL。
  $cargoOut = Join-Path $Root "target\release"
  foreach ($dll in (Get-ChildItem -Path $cargoOut -Filter "*.dll" -File -ErrorAction SilentlyContinue)) {
    $dest = Join-Path $Bundle $dll.Name
    if (-not (Test-Path $dest)) { Copy-Item $dll.FullName $dest }
    [void]$Copied.Add($dll.Name)
  }
  $still = @()
  foreach ($name in $Required) {
    $hit = $Copied | Where-Object { $_ -like "$name-*.dll" -or $_ -like "$name*.dll" } | Select-Object -First 1
    if (-not $hit) { $still += $name }
  }
  if ($still.Count -gt 0) {
    throw "缺少必需的 FFmpeg DLL：$($still -join ', ')。请设置 FFMPEG_DIR，或在 PATH 中提供带这些 DLL 的 ffmpeg.exe。"
  }
}

Write-Host "    已复制 $($Copied.Count) 个 DLL"
Get-ChildItem -Path $Bundle -Filter "*.dll" | ForEach-Object { Write-Host "      - $($_.Name)" }

Write-Host "==> [4/6] 写入启动说明"
@"
墨映 MOYIN 播放器（Windows $Arch）

直接运行 moban-player.exe。
本目录已随包携带 FFmpeg 动态库（*.dll），请保持它们与 moban-player.exe 在同一目录。
"@ | Set-Content -Path (Join-Path $Bundle "README.txt") -Encoding UTF8

Write-Host "==> [5/6] 压缩分发 zip"
$Zip = Join-Path $Dist "MoYinPlayer-$Version-windows-$Arch.zip"
if (Test-Path $Zip) { Remove-Item -Force $Zip }
Compress-Archive -Path $Bundle -DestinationPath $Zip

Write-Host "==> [6/6] 完成"
Write-Host "  目录: $Bundle"
Write-Host "  压缩包: $Zip"
$zipSize = [Math]::Round((Get-Item $Zip).Length / 1MB, 1)
Write-Host "  大小: $zipSize MB"
