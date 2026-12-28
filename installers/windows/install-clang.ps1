$ErrorActionPreference = "Stop"

# CSC needs LLVM-MinGW's target headers, libraries, and LLD even when
# another Clang distribution (for example Visual Studio's) is already installed.
$installRoot = Join-Path $env:LOCALAPPDATA "Programs\\LLVM-MinGW"
$existingToolchain = Get-ChildItem -Path $installRoot -Filter clang.exe -File -Recurse -ErrorAction SilentlyContinue |
    Where-Object { $_.Directory.Name -eq "bin" } |
    Select-Object -First 1
if ($existingToolchain -and
    (Test-Path (Join-Path $existingToolchain.Directory.FullName "llvm-rc.exe")) -and
    (Test-Path (Join-Path $existingToolchain.Directory.FullName "ld.lld.exe"))) {
    $toolchainDirectory = $existingToolchain.Directory.FullName
    $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $entries = @($userPath -split ";" | Where-Object { $_ })
    if ($entries -notcontains $toolchainDirectory) {
        [Environment]::SetEnvironmentVariable("Path", ((@($entries) + $toolchainDirectory) -join ";"), "User")
    }
    $env:Path = "$toolchainDirectory;$env:Path"
    exit 0
}

$architecture = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
switch ($architecture) {
    "X64"   { $toolchainArchitecture = "x86_64" }
    "Arm64" { $toolchainArchitecture = "aarch64" }
    default { throw "Unsupported Windows architecture: $architecture" }
}

Write-Host "Clang and/or llvm-rc is missing. Installing LLVM-MinGW/UCRT for $architecture..."
$release = Invoke-RestMethod -Uri "https://api.github.com/repos/mstorsjo/llvm-mingw/releases/latest"
$assetName = "llvm-mingw-$($release.tag_name)-ucrt-$toolchainArchitecture.zip"
$asset = $release.assets | Where-Object { $_.name -eq $assetName } | Select-Object -First 1
if (-not $asset) {
    throw "LLVM-MinGW release asset '$assetName' was not found."
}

$installRoot = Join-Path $env:LOCALAPPDATA "Programs\LLVM-MinGW"
New-Item -ItemType Directory -Force -Path $installRoot | Out-Null
$archive = Join-Path $env:TEMP $assetName
try {
    Invoke-WebRequest -Uri $asset.browser_download_url -OutFile $archive
    Expand-Archive -Path $archive -DestinationPath $installRoot -Force
}
finally {
    Remove-Item -LiteralPath $archive -Force -ErrorAction SilentlyContinue
}

$clangPath = Get-ChildItem -Path $installRoot -Filter clang.exe -File -Recurse |
    Where-Object { $_.Directory.Name -eq "bin" } |
    Select-Object -First 1
if (-not $clangPath) {
    throw "LLVM-MinGW was installed, but clang.exe could not be located."
}

$toolchainDirectory = $clangPath.Directory.FullName
if (-not (Test-Path (Join-Path $toolchainDirectory "llvm-rc.exe"))) {
    throw "llvm-rc.exe was not found beside clang.exe."
}
if (-not (Test-Path (Join-Path $toolchainDirectory "ld.lld.exe"))) {
    throw "ld.lld.exe was not found beside clang.exe."
}

$userPath = [Environment]::GetEnvironmentVariable("Path", "User")
$entries = @($userPath -split ";" | Where-Object { $_ })
if ($entries -notcontains $toolchainDirectory) {
    [Environment]::SetEnvironmentVariable("Path", ((@($entries) + $toolchainDirectory) -join ";"), "User")
}
$env:Path = "$toolchainDirectory;$env:Path"

& clang --version
if ($LASTEXITCODE -ne 0) { throw "clang --version failed after installing LLVM-MinGW." }

