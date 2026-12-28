$ErrorActionPreference = "Stop"

$installLog = Join-Path $env:TEMP "CSC-Zig-install.log"
Start-Transcript -Path $installLog -Force | Out-Null
Write-Host "Zig installer process: $([Environment]::ProcessPath)"
Write-Host "Local application data: $env:LOCALAPPDATA"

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

# Keep Zig in its own per-user installation directory, separate from CSC.
$zigDirectory = Join-Path $env:LOCALAPPDATA "Programs\Zig"
$zigExecutable = Join-Path $zigDirectory "zig.exe"
$zigLibrary = Join-Path $zigDirectory "lib"
New-Item -ItemType Directory -Path $zigDirectory -Force | Out-Null

if (-not (Test-Path -LiteralPath $zigExecutable -PathType Leaf) -or
    -not (Test-Path -LiteralPath $zigLibrary -PathType Container)) {
    $zigArchive = Join-Path $env:TEMP $zigFile
    $zigExtract = Join-Path $env:TEMP ("zig-extract-" + [guid]::NewGuid().ToString("N"))
    try {
        $zigUrl = "https://ziglang.org/download/$zigVersion/$zigFile"
        Write-Host "Downloading Zig $zigVersion..."
        Invoke-WebRequest -Uri $zigUrl -OutFile $zigArchive
        $sha256 = [System.Security.Cryptography.SHA256]::Create()
        try {
            $fileStream = [System.IO.File]::OpenRead($zigArchive)
            try {
                $hashBytes = $sha256.ComputeHash($fileStream)
            }
            finally {
                $fileStream.Dispose()
            }
        }
        finally {
            $sha256.Dispose()
        }
        $actualHash = ([System.BitConverter]::ToString($hashBytes)).Replace("-", "")
        if ($actualHash -ne $zigHashes[$zigArchitecture]) {
            throw "Zig archive SHA-256 verification failed. Expected $($zigHashes[$zigArchitecture]), got $actualHash."
        }

        # Use the .NET Framework ZIP API already present in Windows PowerShell 5.1.
        # Expand-Archive's module implementation can call a newer three-argument
        # overload that is unavailable in this installer environment.
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [System.IO.Compression.ZipFile]::ExtractToDirectory($zigArchive, $zigExtract)
        $zigBinary = Get-ChildItem -LiteralPath $zigExtract -Filter zig.exe -File -Recurse |
            Select-Object -First 1
        if (-not $zigBinary) { throw "zig.exe was not found in the downloaded archive." }

        $sourceDirectory = $zigBinary.Directory.FullName
        if (-not (Test-Path -LiteralPath (Join-Path $sourceDirectory "lib") -PathType Container)) {
            throw "The Zig standard library was not found beside zig.exe in the downloaded archive."
        }

        Copy-Item -LiteralPath $zigBinary.FullName -Destination $zigExecutable -Force
        if (Test-Path -LiteralPath $zigLibrary) {
            Remove-Item -LiteralPath $zigLibrary -Recurse -Force
        }
        Copy-Item -LiteralPath (Join-Path $sourceDirectory "lib") -Destination $zigLibrary -Recurse -Force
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

# Persist Zig on the current user's PATH and make it available to this process.
$userPath = [Environment]::GetEnvironmentVariable("Path", [EnvironmentVariableTarget]::User)
$pathEntries = @($userPath -split ";" | Where-Object { $_ })
if (-not ($pathEntries | Where-Object { $_.TrimEnd("\") -ieq $zigDirectory.TrimEnd("\") })) {
    $newUserPath = (@($pathEntries) + $zigDirectory) -join ";"
    [Environment]::SetEnvironmentVariable("Path", $newUserPath, [EnvironmentVariableTarget]::User)
}
$env:Path = "$zigDirectory;$env:Path"

$actualVersion = (& $zigExecutable version).Trim()
if ($LASTEXITCODE -ne 0 -or $actualVersion -ne $zigVersion) {
    throw "Zig verification failed. Expected $zigVersion, got $actualVersion."
}
Write-Host "Zig $actualVersion installed at '$zigExecutable' and added to the user PATH."
Stop-Transcript | Out-Null
