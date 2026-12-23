$ErrorActionPreference = "Stop"
$Repository = "Ceebug/Ceescript"
$InstallDirectory = Join-Path $env:LOCALAPPDATA "Programs\Ceescript\bin"
function Get-CompilerAsset {
    $architecture = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
    switch ($architecture) {
        "X64" { return "csc-windows-x86_64.exe" }
        "Arm64" { return "csc-windows-aarch64.exe" }
        "X86" { return "csc-windows-i686.exe" }
        default { throw "Unsupported Windows architecture: $architecture" }
    }
}
Write-Host "Ceescript installer" -ForegroundColor Cyan
$asset = Get-CompilerAsset
Write-Host "Detected architecture: $([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture)"
Write-Host "Selected compiler: $asset"
$clang = Get-Command clang -ErrorAction SilentlyContinue
$llvmRc = Get-Command llvm-rc -ErrorAction SilentlyContinue
if (-not $clang -or -not $llvmRc) {
    if (-not (Get-Command winget -ErrorAction SilentlyContinue)) {
        throw "Clang and llvm-rc are required. Install LLVM-MinGW/UCRT with winget, then rerun this installer."
    }
    Write-Host "Installing LLVM-MinGW/UCRT (Clang and llvm-rc)..." -ForegroundColor Yellow
    winget install --exact --id MartinStorsjo.LLVM-MinGW.UCRT --accept-package-agreements --accept-source-agreements
    if ($LASTEXITCODE -ne 0) { throw "winget could not install LLVM-MinGW/UCRT." }
    $packageRoot = Join-Path $env:LOCALAPPDATA "Microsoft\WinGet\Packages"
    $clangPath = Get-ChildItem -Path $packageRoot -Filter clang.exe -File -Recurse -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -match '\\bin\\clang\.exe$' } | Select-Object -First 1
    if (-not $clangPath) { throw "LLVM-MinGW was installed, but clang.exe could not be located." }
    $toolchainDirectory = $clangPath.Directory.FullName
    if (-not (Test-Path (Join-Path $toolchainDirectory "llvm-rc.exe"))) { throw "llvm-rc.exe was not found beside clang.exe." }
    $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $entries = @($userPath -split ";" | Where-Object { $_ })
    if ($entries -notcontains $toolchainDirectory) {
        [Environment]::SetEnvironmentVariable("Path", ((@($entries) + $toolchainDirectory) -join ";"), "User")
    }
    $env:Path = "$toolchainDirectory;$env:Path"
}
New-Item -ItemType Directory -Force -Path $InstallDirectory | Out-Null
$downloadUrl = "https://github.com/$Repository/releases/latest/download/$asset"
$destination = Join-Path $InstallDirectory "csc.exe"
Write-Host "Downloading the latest Ceescript compiler..."
Invoke-WebRequest -Uri $downloadUrl -OutFile $destination
if (-not (Test-Path $destination) -or (Get-Item $destination).Length -eq 0) { throw "The compiler download was empty or failed." }
$userPath = [Environment]::GetEnvironmentVariable("Path", "User")
$entries = @($userPath -split ";" | Where-Object { $_ })
if ($entries -notcontains $InstallDirectory) {
    [Environment]::SetEnvironmentVariable("Path", ((@($entries) + $InstallDirectory) -join ";"), "User")
}
Write-Host ""
Write-Host "Ceescript was installed to $destination" -ForegroundColor Green
Write-Host "Open a new terminal and run: csc --version"
