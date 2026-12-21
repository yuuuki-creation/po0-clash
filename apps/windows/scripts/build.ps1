param(
    [ValidateSet("x64", "ARM64")]
    [string]$Arch = "x64",
    [string]$Configuration = "Release"
)

$ErrorActionPreference = "Stop"
$WinDir = Split-Path -Parent $PSScriptRoot
$Root = Split-Path -Parent (Split-Path -Parent $WinDir)
$NativeDir = Join-Path $WinDir "native"
$GoArch = if ($Arch -eq "ARM64") { "arm64" } else { "amd64" }
$Rid = if ($Arch -eq "ARM64") { "win-arm64" } else { "win-x64" }

New-Item -ItemType Directory -Force -Path $NativeDir | Out-Null

Write-Host "Building po0core.dll ($GoArch)..."
Push-Location (Join-Path $Root "core-go")
try {
    $env:CGO_ENABLED = "1"
    $env:GOOS = "windows"
    $env:GOARCH = $GoArch
    go build -trimpath -buildmode=c-shared -o (Join-Path $NativeDir "po0core.dll") ./capi
} finally {
    Pop-Location
}

$MihomoSrc = Join-Path $Root "mihomo\upstream"
if (Test-Path (Join-Path $MihomoSrc "go.mod")) {
    Write-Host "Building mihomo.exe ($GoArch)..."
    Push-Location $MihomoSrc
    try {
        $env:CGO_ENABLED = "0"
        $env:GOOS = "windows"
        $env:GOARCH = $GoArch
        go build -trimpath -tags with_gvisor -o (Join-Path $NativeDir "mihomo.exe") .
    } finally {
        Pop-Location
    }
}

Write-Host "Publishing Po0Clash.WinUI ($Rid, $Configuration)..."
dotnet publish (Join-Path $WinDir "Po0Clash.WinUI.csproj") `
    -c $Configuration `
    -r $Rid `
    -p:Platform=$Arch `
    -o (Join-Path $WinDir "dist\$Rid")

Write-Host "Done: $(Join-Path $WinDir "dist\$Rid\po0-clash.exe")"
