$ErrorActionPreference = "Stop"

# CSC needs LLVM-MinGW's target headers, libraries, and LLD even when
# another Clang distribution (for example Visual Studio's) is already installed.
$architecture = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
$installRoot = Join-Path $env:LOCALAPPDATA "Programs\LLVM-MinGW"
$existingToolchain = Get-ChildItem -Path $installRoot -Filter clang.exe -File -Recurse -ErrorAction SilentlyContinue |
    Where-Object { $_.Directory.Name -eq "bin" } |
    Select-Object -First 1
$skipToolchainInstall = $false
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
    $skipToolchainInstall = $true
}

if (-not $skipToolchainInstall) {
switch ($architecture) {
    "X64"   { $toolchainArchitecture = "x86_64" }
    "Arm64" { $toolchainArchitecture = "aarch64" }
    default { throw "Unsupported Windows architecture: $architecture" }
}

Write-Host "Installing LLVM-MinGW/UCRT target toolchain for $architecture..."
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

}

# Zig bundles a Clang-compatible C compiler and LLD with Linux target headers
# and libraries, allowing Windows hosts to produce Linux executables.
$zigVersion = "0.17.1"
$zigArchitecture = switch ($architecture) {
    "X64" { "x86_64" }
    "Arm64" { "aarch64" }
}
$zigFile = "zig-$zigArchitecture-windows-$zigVersion.zip"
$zigHashes = @{
    "x86_64" = "B03F477A1943673E02ACA0F570E8030DFFD536CE1F45CBC4D3326EC31159562E"
    "aarch64" = "4789895BDB1E312A2EA73B2A7C0A0CC8D2AB62BA6976E834A7C54CF443377C15"
}
$zigRoot = Join-Path $env:LOCALAPPDATA "Programs\Zig"
$zigDirectory = Join-Path $zigRoot $zigVersion
$zigExecutable = Join-Path $zigDirectory "zig.exe"
if (-not (Test-Path $zigExecutable)) {
    New-Item -ItemType Directory -Force -Path $zigRoot | Out-Null
    $zigArchive = Join-Path $env:TEMP $zigFile
    $zigExtract = Join-Path $env:TEMP ("zig-extract-" + [guid]::NewGuid().ToString("N"))
    try {
        $zigUrl = "https://ziglang.org/download/$zigVersion/$zigFile"
        Write-Host "Downloading Zig $zigVersion for Linux cross-compilation..."
        Invoke-WebRequest -Uri $zigUrl -OutFile $zigArchive
        $actualHash = (Get-FileHash -Path $zigArchive -Algorithm SHA256).Hash
        if ($actualHash -ne $zigHashes[$zigArchitecture]) {
            throw "Zig archive SHA-256 verification failed. Expected $($zigHashes[$zigArchitecture]), got $actualHash."
        }
        Expand-Archive -Path $zigArchive -DestinationPath $zigExtract
        $zigBinary = Get-ChildItem -Path $zigExtract -Filter zig.exe -File -Recurse | Select-Object -First 1
        if (-not $zigBinary) { throw "zig.exe was not found in the downloaded archive." }
        New-Item -ItemType Directory -Force -Path $zigDirectory | Out-Null
        Copy-Item -Path (Join-Path $zigBinary.Directory.FullName "*") -Destination $zigDirectory -Recurse -Force
    }
    finally {
        Remove-Item -LiteralPath $zigArchive -Force -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath $zigExtract -Recurse -Force -ErrorAction SilentlyContinue
    }
}
$zigPath = [Environment]::GetEnvironmentVariable("Path", "User")
$zigEntries = @($zigPath -split ";" | Where-Object { $_ })
if ($zigEntries -notcontains $zigDirectory) {
    [Environment]::SetEnvironmentVariable("Path", ((@($zigEntries) + $zigDirectory) -join ";"), "User")
}
$env:Path = "$zigDirectory;$env:Path"
& zig version
if ($LASTEXITCODE -ne 0) { throw "zig version failed after installing Zig." }
if ((& zig version).Trim() -ne $zigVersion) { throw "Unexpected Zig version; expected $zigVersion." }

& clang --version
if ($LASTEXITCODE -ne 0) { throw "clang --version failed after installing LLVM-MinGW." }

