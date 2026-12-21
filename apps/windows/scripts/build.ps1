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
$OutDir = Join-Path $WinDir "dist\$Rid"

function Invoke-Checked {
    param([scriptblock]$Cmd, [string]$Name)
    & $Cmd
    if ($LASTEXITCODE -ne 0) {
        throw "$Name failed with exit code $LASTEXITCODE"
    }
}

New-Item -ItemType Directory -Force -Path $NativeDir | Out-Null

Write-Host "Building po0core.dll ($GoArch)..."
Push-Location (Join-Path $Root "core-go")
try {
    $env:CGO_ENABLED = "1"
    $env:GOOS = "windows"
    $env:GOARCH = $GoArch
    Invoke-Checked { go build -trimpath -buildmode=c-shared -o (Join-Path $NativeDir "po0core.dll") ./capi } "go build po0core.dll"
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
        Invoke-Checked { go build -trimpath -tags with_gvisor -o (Join-Path $NativeDir "mihomo.exe") . } "go build mihomo.exe"
    } finally {
        Pop-Location
    }
}

$Proj = Join-Path $WinDir "Po0Clash.WinUI.csproj"
Write-Host "Restoring Po0Clash.WinUI ($Rid)..."
Invoke-Checked { dotnet restore $Proj -r $Rid -p:Platform=$Arch } "dotnet restore"

Write-Host "Publishing Po0Clash.WinUI ($Rid, $Configuration)..."
$MsBuild = Get-Command msbuild.exe -ErrorAction SilentlyContinue
if ($MsBuild) {
    Invoke-Checked {
        & $MsBuild.Source $Proj `
            /t:Publish `
            /p:Configuration=$Configuration `
            /p:Platform=$Arch `
            /p:RuntimeIdentifier=$Rid `
            /p:SelfContained=true `
            /p:PublishDir="$OutDir\" `
            /m
    } "msbuild publish"
} else {
    Invoke-Checked {
        dotnet publish $Proj -c $Configuration -r $Rid -p:Platform=$Arch -o $OutDir
    } "dotnet publish"
}

if (-not (Test-Path (Join-Path $OutDir "po0-clash.exe"))) {
    throw "Publish succeeded but po0-clash.exe was not found in $OutDir"
}
Write-Host "Done: $(Join-Path $OutDir 'po0-clash.exe')"
