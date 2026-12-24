@HEADLINE@

## 本次更新

- Windows、macOS 和 Android 统一使用基于 FlClash 的 po0-clash 客户端。
- 在「配置」中选择「链接」，可导入订阅和节点。
- 在「加白」中选择 po0 或 GGY，保存后可编辑。填写 GGY 流量查询链接即可查看剩余流量。

**Android 升级提醒**：本版恢复了 v8.9.1 的正式包名和签名。v9.0.0 使用独立的 `.dev` 包名，安装新版后两个应用会并存。请先保留旧版，确认新版中的订阅和加白设置齐全后再卸载旧版。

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
