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

# Install zig.exe and its standard library beside csc.exe. The CSC installer
# adds this directory to the user's PATH.
$zigDirectory = $PSScriptRoot
$zigExecutable = Join-Path $zigDirectory "zig.exe"
$zigLibrary = Join-Path $zigDirectory "lib"

if (-not (Test-Path -LiteralPath $zigExecutable -PathType Leaf) -or
    -not (Test-Path -LiteralPath $zigLibrary -PathType Container)) {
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

        Expand-Archive -LiteralPath $zigArchive -DestinationPath $zigExtract
        $zigBinary = Get-ChildItem -LiteralPath $zigExtract -Filter zig.exe -File -Recurse |
            Select-Object -First 1
        if (-not $zigBinary) { throw "zig.exe was not found in the downloaded archive." }

        $sourceLibrary = Join-Path $zigBinary.Directory.FullName "lib"
        if (-not (Test-Path -LiteralPath $sourceLibrary -PathType Container)) {
            throw "The Zig standard library was not found beside zig.exe in the downloaded archive."
        }

        Copy-Item -LiteralPath $zigBinary.FullName -Destination $zigExecutable -Force
        if (Test-Path -LiteralPath $zigLibrary) {
            Remove-Item -LiteralPath $zigLibrary -Recurse -Force
        }
        Copy-Item -LiteralPath $sourceLibrary -Destination $zigLibrary -Recurse -Force
    }
    finally {
        Remove-Item -LiteralPath $zigArchive -Force -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath $zigExtract -Recurse -Force -ErrorAction SilentlyContinue
    }
}

if (-not (Test-Path -LiteralPath $zigExecutable -PathType Leaf)) {
    throw "Zig installation did not create '$zigExecutable'."
}
if (-not (Test-Path -LiteralPath $zigLibrary -PathType Container)) {
    throw "Zig installation did not create its standard library at '$zigLibrary'."
}

$env:Path = "$zigDirectory;$env:Path"
$actualVersion = (& $zigExecutable version).Trim()
if ($LASTEXITCODE -ne 0 -or $actualVersion -ne $zigVersion) {
    throw "Zig verification failed. Expected $zigVersion, got $actualVersion."
}
Write-Host "Zig $actualVersion installed at '$zigExecutable' and ready on PATH."
