@HEADLINE@

## 本次更新

- Android 重新编译了三个架构的安装包，保留原包名和签名证书，同时启用 APK v1、v2、v3 签名，改善部分安装器识别证书的兼容性。
- Windows 和 macOS 沿用 v9.0.1 的安装包，应用内版本仍为 9.0.1。已安装该版本的桌面用户可跳过本次更新。

**Android 升级提醒**：v9.0.1 可直接覆盖安装。v9.0.0 使用独立的 `.dev` 包名，安装新版后两个应用会并存。请先保留旧版，确认新版中的订阅和加白设置齐全后再卸载旧版。

## 安装命令

### macOS（12 及以上，Apple 芯片与 Intel）

在终端整行复制运行：

```bash
d="$(mktemp -d)" && mkdir -p "$d/mnt" && curl -fsSL --retry 3 -o "$d/po0-clash.dmg" "https://github.com/yuuuki-creation/po0-clash/releases/download/@TAG@/po0-clash-@VERSION@-macos-$([ "$(uname -m)" = arm64 ] && echo arm64 || echo amd64).dmg" && hdiutil attach -nobrowse -readonly -quiet "$d/po0-clash.dmg" -mountpoint "$d/mnt" && { osascript -e 'quit app "po0-clash"' >/dev/null 2>&1 || true; sleep 2; } && { [ -w /Applications ] && { [ ! -e /Applications/po0-clash.app ] || [ -w /Applications/po0-clash.app ]; } && s= || s=sudo; } && $s rm -rf /Applications/po0-clash.app && $s ditto "$d/mnt/po0-clash.app" /Applications/po0-clash.app && hdiutil detach "$d/mnt" -quiet && rm -rf "$d" && open /Applications/po0-clash.app
```

### Windows（10 / 11，x64）

在 PowerShell 整行复制运行：

```powershell
$ProgressPreference = 'SilentlyContinue'; $p = Join-Path $env:TEMP "po0-clash-@VERSION@-setup.exe"; Invoke-WebRequest -UseBasicParsing -Uri https://github.com/yuuuki-creation/po0-clash/releases/download/@TAG@/po0-clash-@VERSION@-windows-amd64-setup.exe -OutFile $p; Start-Process -Wait -FilePath $p -ArgumentList '/SILENT'; Remove-Item -LiteralPath $p -Force -ErrorAction SilentlyContinue
```
