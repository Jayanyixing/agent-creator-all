#requires -Version 5.1
<#
.SYNOPSIS
    Build and install all 4 native Windows x64 Rust binaries for agent-creator-win.

.DESCRIPTION
    Refreshes PATH, optionally runs workspace or crate tests, builds release binaries
    via Cargo, stages and installs each .exe to both %USERPROFILE%\.local\bin\ and each
    crate's dist\ directory, then prints --version and SHA-256 for every binary.

.PARAMETER SkipTests
    Skip running `cargo test` before building release binaries.

.PARAMETER Crates
    Optional subset of crates to test/build/install.
    Allowed values: ac-tools, cad-dxf-rs, photoshop-mcp-rs, sketchup-mcp-rs.
    Defaults to all 4 crates.

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File .\build_all.ps1

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File .\build_all.ps1 -SkipTests -Crates ac-tools,cad-dxf-rs
#>
[CmdletBinding()]
param(
    [switch]$SkipTests,
    [string[]]$Crates = @('ac-tools', 'cad-dxf-rs', 'photoshop-mcp-rs', 'sketchup-mcp-rs')
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Refresh-SessionPath {
    $machinePath = [Environment]::GetEnvironmentVariable('Path', 'Machine')
    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    $parts = @()
    if (-not [string]::IsNullOrWhiteSpace($machinePath)) {
        $parts += $machinePath
    }
    if (-not [string]::IsNullOrWhiteSpace($userPath)) {
        $parts += $userPath
    }
    if ($parts.Count -gt 0) {
        $env:Path = ($parts -join ';')
    }
    if (-not [string]::IsNullOrWhiteSpace($env:USERPROFILE)) {
        $cargoBin = Join-Path -Path $env:USERPROFILE -ChildPath '.cargo\bin'
        if ((Test-Path -LiteralPath $cargoBin) -and ($env:Path -notlike "*$cargoBin*")) {
            $env:Path = "$cargoBin;$env:Path"
        }
    }
}

function Ensure-Directory {
    param([Parameter(Mandatory = $true)][string]$Path)
    if (-not (Test-Path -LiteralPath $Path)) {
        New-Item -ItemType Directory -Path $Path -Force | Out-Null
    }
}

function Install-StagedBinary {
    param(
        [Parameter(Mandatory = $true)][string]$SourceExe,
        [Parameter(Mandatory = $true)][string]$DestDir,
        [Parameter(Mandatory = $true)][string]$ExeName
    )
    Ensure-Directory -Path $DestDir
    $destPath = Join-Path -Path $DestDir -ChildPath $ExeName
    if (Test-Path -LiteralPath $destPath -PathType Container) {
        throw "Invalid binary destination (is a directory): $destPath"
    }

    $tmpName = ".$ExeName.tmp.$PID.$([Guid]::NewGuid().ToString('N').Substring(0, 8)).exe"
    $tmpPath = Join-Path -Path $DestDir -ChildPath $tmpName
    try {
        Copy-Item -LiteralPath $SourceExe -Destination $tmpPath -Force
        $verOut = & $tmpPath --version
        if ($LASTEXITCODE -ne 0) {
            throw "Staged binary failed --version check (exit $LASTEXITCODE): $tmpPath"
        }
        Move-Item -LiteralPath $tmpPath -Destination $destPath -Force
        $tmpPath = $null
    }
    finally {
        if ($tmpPath -and (Test-Path -LiteralPath $tmpPath)) {
            Remove-Item -LiteralPath $tmpPath -Force -ErrorAction SilentlyContinue
        }
    }
    return $destPath
}

Refresh-SessionPath

$repoRoot = $PSScriptRoot
$skillWinDir = [System.IO.Path]::Combine($repoRoot, 'skills', 'agent-creator-win')
$workspaceDir = $skillWinDir
$workspaceManifest = Join-Path -Path $workspaceDir -ChildPath 'Cargo.toml'
if (-not (Test-Path -LiteralPath $workspaceManifest -PathType Leaf)) {
    $workspaceDir = $repoRoot
    $workspaceManifest = Join-Path -Path $repoRoot -ChildPath 'Cargo.toml'
}
if (-not (Test-Path -LiteralPath $workspaceManifest -PathType Leaf)) {
    Write-Error "Workspace Cargo.toml not found under skills\agent-creator-win or repo root."
    exit 1
}

$cargoCmd = Get-Command -Name 'cargo' -ErrorAction SilentlyContinue
if (-not $cargoCmd) {
    Write-Error 'cargo not found on PATH. Install Rust via https://rustup.rs and retry.'
    exit 1
}

$allCrateNames = @('ac-tools', 'cad-dxf-rs', 'photoshop-mcp-rs', 'sketchup-mcp-rs')
$crateMap = @{
    'ac-tools'         = [System.IO.Path]::Combine($repoRoot, 'skills', 'agent-creator-win', 'rust', 'ac-tools')
    'cad-dxf-rs'       = [System.IO.Path]::Combine($repoRoot, 'skills', 'agent-creator-win', 'rust', 'cad-dxf-rs')
    'photoshop-mcp-rs' = [System.IO.Path]::Combine($repoRoot, 'skills', 'agent-creator-win', 'rust', 'photoshop-mcp-rs')
    'sketchup-mcp-rs'  = [System.IO.Path]::Combine($repoRoot, 'skills', 'agent-creator-win', 'mcp', 'sketchup')
}

$selectedCrates = New-Object System.Collections.Generic.List[string]
foreach ($item in $Crates) {
    foreach ($piece in ($item -split ',')) {
        $trimmed = $piece.Trim()
        if ([string]::IsNullOrWhiteSpace($trimmed)) {
            continue
        }
        if (-not $crateMap.ContainsKey($trimmed)) {
            Write-Error ("Unknown crate '{0}'. Allowed values: {1}" -f $trimmed, ($allCrateNames -join ', '))
            exit 1
        }
        if (-not $selectedCrates.Contains($trimmed)) {
            $selectedCrates.Add($trimmed)
        }
    }
}

if ($selectedCrates.Count -eq 0) {
    foreach ($c in $allCrateNames) {
        $selectedCrates.Add($c)
    }
}

foreach ($c in $selectedCrates) {
    $cDir = $crateMap[$c]
    $cManifest = Join-Path -Path $cDir -ChildPath 'Cargo.toml'
    if (-not (Test-Path -LiteralPath $cManifest -PathType Leaf)) {
        Write-Error "Crate manifest not found for '$c': $cManifest"
        exit 1
    }
}

$isWorkspaceAll = ($selectedCrates.Count -eq $allCrateNames.Count)

Write-Host ('==> Rust toolchain: {0}' -f (& cargo --version))
Write-Host ('==> Target crates : {0}' -f ($selectedCrates -join ', '))

Push-Location -LiteralPath $workspaceDir
try {
    if (-not $SkipTests) {
        if ($isWorkspaceAll) {
            Write-Host '==> Running cargo test --workspace ...'
            & cargo test --workspace
            if ($LASTEXITCODE -ne 0) {
                Write-Error "cargo test --workspace failed with exit code $LASTEXITCODE."
                exit $LASTEXITCODE
            }
        }
        else {
            $testArgs = New-Object System.Collections.Generic.List[string]
            $testArgs.Add('test')
            foreach ($c in $selectedCrates) {
                $testArgs.Add('-p')
                $testArgs.Add($c)
            }
            Write-Host ('==> Running cargo {0} ...' -f ($testArgs -join ' '))
            & cargo @testArgs
            if ($LASTEXITCODE -ne 0) {
                Write-Error "cargo test failed with exit code $LASTEXITCODE."
                exit $LASTEXITCODE
            }
        }
    }
    else {
        Write-Host '==> Skipping cargo test (-SkipTests specified).'
    }

    $buildArgs = New-Object System.Collections.Generic.List[string]
    $buildArgs.Add('build')
    $buildArgs.Add('--release')
    if ($isWorkspaceAll) {
        $buildArgs.Add('--workspace')
    }
    else {
        foreach ($c in $selectedCrates) {
            $buildArgs.Add('-p')
            $buildArgs.Add($c)
        }
    }
    $buildArgs.Add('--message-format=json-render-diagnostics')

    Write-Host ('==> Running cargo {0} ...' -f (($buildArgs | Where-Object { $_ -notlike '--message-format*' }) -join ' '))
    $jsonLines = & cargo @buildArgs
    if ($LASTEXITCODE -ne 0) {
        Write-Error "cargo build --release failed with exit code $LASTEXITCODE."
        exit $LASTEXITCODE
    }

    $builtPaths = @{}
    foreach ($line in $jsonLines) {
        if ([string]::IsNullOrWhiteSpace($line) -or (-not $line.TrimStart().StartsWith('{'))) {
            continue
        }
        try {
            $evt = $line | ConvertFrom-Json
        }
        catch {
            continue
        }
        if ($evt.reason -eq 'compiler-artifact' -and $evt.executable) {
            $targetName = $evt.target.name
            if ($crateMap.ContainsKey($targetName)) {
                $builtPaths[$targetName] = [string]$evt.executable
            }
        }
    }

    $defaultTargetRoot = if (-not [string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
        $env:CARGO_TARGET_DIR
    }
    else {
        Join-Path -Path $workspaceDir -ChildPath 'target'
    }

    $localBinDir = [System.IO.Path]::Combine($env:USERPROFILE, '.local', 'bin')
    Ensure-Directory -Path $localBinDir

    $summaryRows = New-Object System.Collections.Generic.List[object]

    foreach ($c in $selectedCrates) {
        $exeName = "$c.exe"
        $sourceExe = $null
        if ($builtPaths.ContainsKey($c)) {
            $sourceExe = $builtPaths[$c]
        }
        else {
            $fallbackExe = [System.IO.Path]::Combine($defaultTargetRoot, 'release', $exeName)
            if (Test-Path -LiteralPath $fallbackExe -PathType Leaf) {
                $sourceExe = $fallbackExe
            }
        }

        if (-not $sourceExe -or (-not (Test-Path -LiteralPath $sourceExe -PathType Leaf))) {
            Write-Error "Cargo did not produce release executable for '$c'."
            exit 1
        }

        $crateDistDir = Join-Path -Path $crateMap[$c] -ChildPath 'dist'
        $distInstalled = Install-StagedBinary -SourceExe $sourceExe -DestDir $crateDistDir -ExeName $exeName
        $localInstalled = Install-StagedBinary -SourceExe $sourceExe -DestDir $localBinDir -ExeName $exeName

        $versionLine = ((& $localInstalled --version) | Select-Object -First 1)
        if ($LASTEXITCODE -ne 0) {
            Write-Error "Failed to query --version from $localInstalled"
            exit 1
        }
        $hashObj = Get-FileHash -Algorithm SHA256 -LiteralPath $localInstalled
        $sha256 = $hashObj.Hash.ToLowerInvariant()

        $summaryRows.Add([PSCustomObject]@{
            Binary   = $exeName
            Version  = ([string]$versionLine).Trim()
            SHA256   = $sha256
            LocalBin = $localInstalled
            DistBin  = $distInstalled
        })
    }

    Write-Host ''
    Write-Host ('=== Installed Windows Rust binaries ({0}) ===' -f $localBinDir)
    foreach ($row in $summaryRows) {
        Write-Host ('  {0,-22} {1,-34} sha256={2}' -f $row.Binary, $row.Version, $row.SHA256)
        Write-Host ('    local : {0}' -f $row.LocalBin)
        Write-Host ('    dist  : {0}' -f $row.DistBin)
    }

    if ($env:Path -notlike "*$localBinDir*") {
        Write-Host ''
        Write-Host ('NOTE: {0} is not on your current PATH. Add it to User PATH or reference full .exe paths in MCP configs.' -f $localBinDir)
    }
}
finally {
    Pop-Location
}

exit 0
