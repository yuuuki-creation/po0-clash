@HEADLINE@

## 本次更新

- 修复 Windows、macOS 和 Android 升级后部分订阅和加白条目未导入的问题。已升级到 v9.0.1 或 v9.0.2 的用户也会在首次启动时重新检查旧数据。
- 补读 v7 和 v8 的文本订阅缓存、手动节点及 v9.0.0 桌面版的配置。保留当前选中的订阅，按订阅地址去重。
- 修复 v6.1 的 GGY 独立开关未迁移的问题。已有的新版加白文件会保留。

**升级前请保留旧版数据。** Android v9.0.0 使用独立的 `.dev` 包名，正式版无法直接读取它的数据。请先从 v9.0.0 导出备份，在新版恢复订阅。该备份不含加白凭据，请从原服务重新获取令牌或链接，确认新版可用后再卸载旧版。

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
