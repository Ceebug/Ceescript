$ErrorActionPreference = "Stop"

$architecture = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
$zigArchitecture = switch ($architecture) {
    "X64" { "x86_64" }
    "Arm64" { "aarch64" }
    default { throw "Unsupported Windows architecture: $architecture" }
}

$zigVersion = "0.17.1"
$zigFile = "zig-$zigArchitecture-windows-$zigVersion.zip"
$zigHashes = @{
    "x86_64" = "B03F477A1943673E02ACA0F570E8030DFFD536CE1F45CBC4D3326EC31159562E"
    "aarch64" = "4789895BDB1E312A2EA73B2A7C0A0CC8D2AB62BA6976E834A7C54CF443377C15"
}
$zigRoot = Join-Path $env:LOCALAPPDATA "ProgramsZig"
$zigDirectory = Join-Path $zigRoot $zigVersion
$zigExecutable = Join-Path $zigDirectory "zig.exe"

if (-not (Test-Path $zigExecutable)) {
    New-Item -ItemType Directory -Force -Path $zigRoot | Out-Null
    $zigArchive = Join-Path $env:TEMP $zigFile
    $zigExtract = Join-Path $env:TEMP ("zig-extract-" + [guid]::NewGuid().ToString("N"))
    try {
        $zigUrl = "https://ziglang.org/download/$zigVersion/$zigFile"
        Write-Host "Downloading Zig $zigVersion..."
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

$userPath = [Environment]::GetEnvironmentVariable("Path", "User")
$entries = @($userPath -split ";" | Where-Object { $_ })
if ($entries -notcontains $zigDirectory) {
    [Environment]::SetEnvironmentVariable("Path", ((@($entries) + $zigDirectory) -join ";"), "User")
}
$env:Path = "$zigDirectory;$env:Path"

$actualVersion = (& $zigExecutable version).Trim()
if ($LASTEXITCODE -ne 0 -or $actualVersion -ne $zigVersion) {
    throw "Zig verification failed. Expected $zigVersion, got $actualVersion."
}
Write-Host "Zig $actualVersion is ready."
