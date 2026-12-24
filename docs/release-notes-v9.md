@HEADLINE@

## 安装命令

### macOS（11 及以上，Apple 芯片与 Intel）

在终端整行复制运行：

```bash
d="$(mktemp -d)" && mkdir -p "$d/mnt" && curl -fsSL --retry 3 -o "$d/po0-clash.dmg" "https://github.com/yuuuki-creation/po0-clash/releases/download/@TAG@/po0-clash_@VERSION@_$([ "$(uname -m)" = arm64 ] && echo aarch64 || echo x86_64).dmg" && hdiutil attach -nobrowse -readonly -quiet "$d/po0-clash.dmg" -mountpoint "$d/mnt" && { osascript -e 'quit app "po0-clash"' >/dev/null 2>&1 || true; sleep 2; } && { [ -w /Applications ] && { [ ! -e /Applications/po0-clash.app ] || [ -w /Applications/po0-clash.app ]; } && s= || s=sudo; } && $s rm -rf /Applications/po0-clash.app && $s ditto "$d/mnt/po0-clash.app" /Applications/po0-clash.app && hdiutil detach "$d/mnt" -quiet && rm -rf "$d" && open /Applications/po0-clash.app
```

### Windows（10 / 11，x64）

在 PowerShell 整行复制运行：

```powershell
$ProgressPreference = 'SilentlyContinue'; $p = Join-Path $env:TEMP "po0-clash-@VERSION@-setup.exe"; Invoke-WebRequest -UseBasicParsing -Uri https://github.com/yuuuki-creation/po0-clash/releases/download/@TAG@/po0-clash_@VERSION@_x64-setup.exe -OutFile $p; Start-Process -Wait -FilePath $p -ArgumentList '/S'; Remove-Item -LiteralPath $p -Force -ErrorAction SilentlyContinue
```
