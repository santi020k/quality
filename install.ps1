# Installs the quality binary for Windows from a GitHub release, after checking its SHA-256 checksum,
# and adds its directory to your PATH. Without a version, it installs the latest release:
#   irm https://quality.santi020k.com/install.ps1 | iex
#   $env:QUALITY_VERSION = "v4.4.0"; irm https://quality.santi020k.com/install.ps1 | iex
# QUALITY_INSTALL_DIR picks the directory, by default %LOCALAPPDATA%\Quality\bin, where the earlier
# installation steps put it too. QUALITY_NO_MODIFY_PATH=1 leaves your PATH as it is.

# A script block keeps these settings out of the session that runs `iex`, and `throw` stops the
# installer without closing that session, as `exit` would.
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    Set-StrictMode -Version 3.0

    $repository = 'santi020k/quality'
    $version = if ($env:QUALITY_VERSION) { $env:QUALITY_VERSION } else { 'latest' }
    if ($version -ne 'latest' -and $version -notmatch '^v[0-9]') {
        throw "QUALITY_VERSION must be 'latest' or a tag beginning with v followed by a number."
    }
    # Windows on arm64 runs the x64 binary too.
    if (-not [Environment]::Is64BitOperatingSystem) {
        throw 'There is no quality binary for 32-bit Windows.'
    }

    $asset = 'quality-x86_64-pc-windows-msvc.zip'
    $releasePath = if ($version -eq 'latest') { 'releases/latest/download' } else { "releases/download/$version" }
    $baseUrl = if ($env:QUALITY_RELEASE_BASE_URL) { $env:QUALITY_RELEASE_BASE_URL } else { 'https://github.com' }
    $downloadUrl = "$baseUrl/$repository/$releasePath"
    $temporary = Join-Path ([IO.Path]::GetTempPath()) "quality-install-$([Guid]::NewGuid())"
    New-Item -ItemType Directory -Path $temporary | Out-Null

    try {
        # Windows PowerShell 5.1 may not offer TLS 1.2 by default.
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
        $archive = Join-Path $temporary $asset
        $checksums = "$archive.sha256"
        Write-Host "Downloading $asset..."
        Invoke-WebRequest -UseBasicParsing -Uri "$downloadUrl/$asset" -OutFile $archive
        Invoke-WebRequest -UseBasicParsing -Uri "$downloadUrl/$asset.sha256" -OutFile $checksums

        # Use only the entry that names this archive, as install.sh does.
        $pattern = '^([0-9A-Fa-f]{64})(?: {2}| \*| )' + [regex]::Escape($asset) + '$'
        $entries = @(Get-Content -LiteralPath $checksums | ForEach-Object { $_.TrimEnd("`r") } | Where-Object { $_ -match $pattern })
        if ($entries.Count -ne 1) {
            throw "The checksum file must contain exactly one SHA-256 entry for $asset."
        }
        $expected = ($entries[0] -replace $pattern, '$1').ToLowerInvariant()
        # Not Get-FileHash: Windows PowerShell 5.1 started from PowerShell 7 inherits its module
        # path and cannot load the script module that defines it.
        $stream = [IO.File]::OpenRead($archive)
        try {
            $sha256 = [Security.Cryptography.SHA256]::Create()
            try {
                $actual = ([BitConverter]::ToString($sha256.ComputeHash($stream)) -replace '-', '').ToLowerInvariant()
            } finally {
                $sha256.Dispose()
            }
        } finally {
            $stream.Dispose()
        }
        if ($actual -ne $expected) {
            throw "Checksum mismatch for ${asset}: expected $expected, got $actual."
        }
        Write-Host "Verified the SHA-256 checksum of $asset."

        # Not Expand-Archive either: that inherited path can load PowerShell 7's version, which
        # calls an overload that .NET Framework does not have.
        $extracted = Join-Path $temporary 'extracted'
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [IO.Compression.ZipFile]::ExtractToDirectory($archive, $extracted)
        $binary = Join-Path $extracted 'quality.exe'
        if (-not (Test-Path -LiteralPath $binary -PathType Leaf)) {
            throw 'The release archive does not contain quality.exe.'
        }

        $installDirectory = if ($env:QUALITY_INSTALL_DIR) { $env:QUALITY_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Quality\bin' }
        New-Item -ItemType Directory -Force -Path $installDirectory | Out-Null
        Copy-Item -LiteralPath $binary -Destination (Join-Path $installDirectory 'quality.exe') -Force
        Write-Host "Installed quality to $(Join-Path $installDirectory 'quality.exe')"

        if ($env:QUALITY_NO_MODIFY_PATH -eq '1') {
            if (($env:Path -split ';') -notcontains $installDirectory) {
                Write-Host "Add $installDirectory to PATH to run quality from any directory."
            }
            return
        }

        # Reads and writes the user's PATH unexpanded, so entries like %USERPROFILE%\bin stay as they are.
        $environment = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
        try {
            $path = [string]$environment.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
            $directories = @($path -split ';' | Where-Object { $_ })
            if ($directories -notcontains $installDirectory) {
                $environment.SetValue('Path', (($directories + $installDirectory) -join ';'), [Microsoft.Win32.RegistryValueKind]::ExpandString)
                # Setting a variable through .NET tells Windows that the environment changed, so new
                # terminals see the PATH. This one is removed again right away.
                [Environment]::SetEnvironmentVariable('QUALITY_INSTALL_PATH_CHANGED', '1', 'User')
                [Environment]::SetEnvironmentVariable('QUALITY_INSTALL_PATH_CHANGED', $null, 'User')
                Write-Host "Added $installDirectory to your PATH. Terminals that were already open need a restart to see it."
            }
        } finally {
            $environment.Close()
        }
        if (($env:Path -split ';') -notcontains $installDirectory) {
            $env:Path = "$env:Path;$installDirectory"
        }
    } finally {
        Remove-Item -LiteralPath $temporary -Recurse -Force -ErrorAction SilentlyContinue
    }
}
