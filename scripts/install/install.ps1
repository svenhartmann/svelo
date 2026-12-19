# Installs the latest published Svelo release on Windows.
#
#   irm https://raw.githubusercontent.com/svenhartmann/svelo/main/scripts/install/install.ps1 | iex
#
# Environment:
#   SVELO_VERSION       version to install, e.g. 0.1.3 (default: latest release)
#   SVELO_INSTALL_DIR   target directory (default: %LOCALAPPDATA%\Programs\svelo)
#   SVELO_DOWNLOAD_URL  base URL with the release assets (default: GitHub release of that version)
#   SVELO_DESKTOP       0 skips the desktop app svelo-desktop.exe (default: install it)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

& {
    $repo = 'svenhartmann/svelo'
    $installDir = if ($env:SVELO_INSTALL_DIR) { $env:SVELO_INSTALL_DIR } elseif ($env:ARCHGUARD_INSTALL_DIR) { $env:ARCHGUARD_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\svelo' }
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    # Only x64 is built; Windows on ARM runs it through x64 emulation.
    $target = 'x86_64-pc-windows-msvc'
    if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { Write-Host 'Windows ARM64: installing the x64 build (runs under emulation).' }

    $version = if ($env:SVELO_VERSION) { $env:SVELO_VERSION } else { $env:ARCHGUARD_VERSION }
    if (-not $version) {
        # The API only lists published releases, never drafts or pre-releases.
        $version = (Invoke-RestMethod "https://api.github.com/repos/$repo/releases/latest" -UseBasicParsing).tag_name
    }
    $version = $version.TrimStart('v')
    if (-not $version) { throw 'svelo install: could not determine the latest release' }
    $base = if ($env:SVELO_DOWNLOAD_URL) { $env:SVELO_DOWNLOAD_URL } elseif ($env:ARCHGUARD_DOWNLOAD_URL) { $env:ARCHGUARD_DOWNLOAD_URL } else { "https://github.com/$repo/releases/download/v$version" }

    $stem = "svelo-$version-$target"
    $archive = "$stem.zip"
    function Assert-Checksum($file, $sums) {
        $name = Split-Path $file -Leaf
        $line = Get-Content $sums | Where-Object { ($_ -split '\s+')[1] -eq $name } | Select-Object -First 1
        if (-not $line) { throw "svelo install: no checksum for $name in $(Split-Path $sums -Leaf)" }
        if ((Get-FileHash $file -Algorithm SHA256).Hash -ne ($line -split '\s+')[0]) { throw "svelo install: checksum mismatch for $name" }
    }

    # A running exe cannot be overwritten but can be renamed: the old one moves
    # to .old (the desktop app removes it at its next start).
    function Install-Exe($source, $name) {
        $dest = Join-Path $installDir $name
        Remove-Item "$dest.old" -Force -ErrorAction SilentlyContinue
        if (Test-Path $dest) { Move-Item $dest "$dest.old" -Force }
        Copy-Item $source $dest -Force
        Write-Host "Installed $dest"
    }

    $tmp = Join-Path ([IO.Path]::GetTempPath()) ("svelo-" + [Guid]::NewGuid())
    New-Item -ItemType Directory -Path $tmp | Out-Null
    try {
        Write-Host "Downloading Svelo $version for $target ..."
        Invoke-WebRequest "$base/$archive" -OutFile (Join-Path $tmp $archive) -UseBasicParsing
        Invoke-WebRequest "$base/SHA256SUMS" -OutFile (Join-Path $tmp 'SHA256SUMS') -UseBasicParsing

        Assert-Checksum (Join-Path $tmp $archive) (Join-Path $tmp 'SHA256SUMS')

        Expand-Archive (Join-Path $tmp $archive) -DestinationPath (Join-Path $tmp 'x')
        $binary = Join-Path $tmp "x\$stem\svelo.exe"
        if (-not (Test-Path $binary)) { throw "svelo install: archive does not contain $stem\svelo.exe" }

        New-Item -ItemType Directory -Force -Path $installDir | Out-Null
        Install-Exe $binary 'svelo.exe'

        # Desktop app: portable ZIP from the same release, checked against SHA256SUMS-desktop.
        $desktopOpt = if ($null -ne $env:SVELO_DESKTOP) { $env:SVELO_DESKTOP } else { $env:ARCHGUARD_DESKTOP }
        if ($desktopOpt -ne '0') {
            $package = "Svelo-$version-$target-portable.zip"
            try {
                Invoke-WebRequest "$base/$package" -OutFile (Join-Path $tmp $package) -UseBasicParsing
                Invoke-WebRequest "$base/SHA256SUMS-desktop" -OutFile (Join-Path $tmp 'SHA256SUMS-desktop') -UseBasicParsing
                $found = $true
            } catch { $found = $false; Write-Host "No desktop app in release $version; skipped." }
            if ($found) {
                Assert-Checksum (Join-Path $tmp $package) (Join-Path $tmp 'SHA256SUMS-desktop')
                Expand-Archive (Join-Path $tmp $package) -DestinationPath (Join-Path $tmp 'd')
                $desktop = Join-Path $tmp ("d\" + $package.Substring(0, $package.Length - 4) + "\svelo-desktop.exe")
                if (-not (Test-Path $desktop)) { throw "svelo install: $package does not contain svelo-desktop.exe" }
                Install-Exe $desktop 'svelo-desktop.exe'
            }
        }
    } finally {
        Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
    }

    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (-not (($userPath -split ';') -contains $installDir)) {
        [Environment]::SetEnvironmentVariable('Path', (@($userPath, $installDir) | Where-Object { $_ }) -join ';', 'User')
        $env:Path = "$env:Path;$installDir"
        Write-Host "Added $installDir to your user PATH (new terminals pick it up)."
    }
    if (Test-Path (Join-Path $env:LOCALAPPDATA 'Programs\archguard\archguard.exe')) {
        Write-Host 'Note: ArchGuard was renamed to Svelo. You can remove the old Programs\archguard folder once migrated.'
    }
    Write-Host 'Update later with: svelo update'
}
