#requires -Version 5.1
<#
.SYNOPSIS
    Multi-client Windows installer and updater for agent-creator-win.

.DESCRIPTION
    Syncs skills\agent-creator-win to one or more Windows AI client user skill
    directories (antigravity, codex, claude, gemini, hermes), automatically backs
    up existing installations to %LOCALAPPDATA%\agent-creator-win\backups\<timestamp>\,
    preserves runtime and build directories (.venv, node_modules, dist, target),
    and reports whether any of the 4 native Windows Rust binaries are missing or stale.

.PARAMETER Client
    One or more clients to install/sync: antigravity, codex, claude, gemini, hermes, all.
    Defaults to all.

.PARAMETER DryRun
    Preview planned file additions, updates, deletions, backups, preserved directories,
    and Rust binary freshness without modifying disk.

.PARAMETER SkipBuild
    Do not invoke build_all.ps1 automatically when Rust binaries are missing or stale.

.PARAMETER BackupDir
    Optional custom root directory for pre-update backups. A timestamped subfolder is
    created inside this directory. Defaults to %LOCALAPPDATA%\agent-creator-win\backups.

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -DryRun -Client antigravity

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -Client antigravity,codex
#>
[CmdletBinding()]
param(
    [ValidateSet('antigravity', 'codex', 'claude', 'gemini', 'hermes', 'all')]
    [string[]]$Client = @('all'),
    [switch]$DryRun,
    [switch]$SkipBuild,
    [string]$BackupDir = ''
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$SkillName = 'agent-creator-win'
$PreservedDirNames = @('.venv', 'node_modules', 'dist', 'target')
$IgnoredSourceDirNames = @('.venv', 'node_modules', 'dist', 'target', '__pycache__', '.pytest_cache', '.git')
$AllClients = @('antigravity', 'codex', 'claude', 'gemini', 'hermes')

function Get-FullNormalizedPath {
    param([Parameter(Mandatory = $true)][string]$Path)
    $full = [System.IO.Path]::GetFullPath($Path)
    return $full.TrimEnd('\', '/')
}

function Test-SameOrNestedPath {
    param(
        [Parameter(Mandatory = $true)][string]$PathA,
        [Parameter(Mandatory = $true)][string]$PathB
    )
    $a = (Get-FullNormalizedPath -Path $PathA).ToLowerInvariant()
    $b = (Get-FullNormalizedPath -Path $PathB).ToLowerInvariant()
    if ($a -eq $b) {
        return $true
    }
    if ($a.StartsWith("$b\") -or $b.StartsWith("$a\")) {
        return $true
    }
    return $false
}

function Get-ClientTargetInfo {
    param([Parameter(Mandatory = $true)][string]$ClientName)

    $homeDir = $env:USERPROFILE
    if ([string]::IsNullOrWhiteSpace($homeDir)) {
        throw 'USERPROFILE environment variable is not set.'
    }

    switch ($ClientName) {
        'antigravity' {
            $baseDir = [System.IO.Path]::Combine($homeDir, '.gemini', 'config')
            $skillDir = [System.IO.Path]::Combine($baseDir, 'skills', $SkillName)
        }
        'codex' {
            $baseDir = if (-not [string]::IsNullOrWhiteSpace($env:CODEX_HOME)) {
                $env:CODEX_HOME
            }
            else {
                [System.IO.Path]::Combine($homeDir, '.codex')
            }
            $skillDir = [System.IO.Path]::Combine($baseDir, 'skills', $SkillName)
        }
        'claude' {
            $baseDir = [System.IO.Path]::Combine($homeDir, '.claude')
            $skillDir = [System.IO.Path]::Combine($baseDir, 'skills', $SkillName)
        }
        'gemini' {
            $baseDir = [System.IO.Path]::Combine($homeDir, '.gemini')
            $skillDir = [System.IO.Path]::Combine($baseDir, 'skills', $SkillName)
        }
        'hermes' {
            $baseDir = if (-not [string]::IsNullOrWhiteSpace($env:HERMES_HOME)) {
                $env:HERMES_HOME
            }
            else {
                [System.IO.Path]::Combine($homeDir, '.hermes')
            }
            $skillDir = [System.IO.Path]::Combine($baseDir, 'skills', $SkillName)
        }
        default {
            throw "Unsupported client: $ClientName"
        }
    }

    return [PSCustomObject]@{
        Name     = $ClientName
        BaseDir  = $baseDir
        SkillDir = $skillDir
    }
}

function Test-RelativePathHasExcludedSegment {
    param(
        [Parameter(Mandatory = $true)][string]$RelativePath,
        [Parameter(Mandatory = $true)][string[]]$ExcludedNames
    )
    $segments = $RelativePath -split '[\\/]'
    foreach ($seg in $segments) {
        foreach ($ex in $ExcludedNames) {
            if ($seg.Equals($ex, [System.StringComparison]::OrdinalIgnoreCase)) {
                return $true
            }
        }
    }
    return $false
}

function Get-TrackedFileMap {
    param(
        [Parameter(Mandatory = $true)][string]$RootDir,
        [Parameter(Mandatory = $true)][string[]]$ExcludedDirNames
    )
    $map = @{}
    if (-not (Test-Path -LiteralPath $RootDir -PathType Container)) {
        return $map
    }
    $rootNorm = Get-FullNormalizedPath -Path $RootDir
    $prefixLen = $rootNorm.Length + 1

    $stack = New-Object System.Collections.Generic.Stack[string]
    $stack.Push($rootNorm)
    while ($stack.Count -gt 0) {
        $current = $stack.Pop()
        $entries = @(Get-ChildItem -LiteralPath $current -Force -ErrorAction Stop)
        foreach ($entry in $entries) {
            $full = $entry.FullName
            $rel = $full.Substring($prefixLen)
            if ($entry.PSIsContainer) {
                $skip = $false
                foreach ($ex in $ExcludedDirNames) {
                    if ($entry.Name.Equals($ex, [System.StringComparison]::OrdinalIgnoreCase)) {
                        $skip = $true
                        break
                    }
                }
                if (-not $skip) {
                    $stack.Push($full)
                }
            }
            else {
                $map[$rel] = $full
            }
        }
    }
    return $map
}

function Find-PreservedDirs {
    param(
        [Parameter(Mandatory = $true)][string]$RootDir,
        [Parameter(Mandatory = $true)][string[]]$PreservedNames
    )
    $found = New-Object System.Collections.Generic.List[string]
    if (-not (Test-Path -LiteralPath $RootDir -PathType Container)) {
        return $found
    }
    $rootNorm = Get-FullNormalizedPath -Path $RootDir
    $prefixLen = $rootNorm.Length + 1

    $stack = New-Object System.Collections.Generic.Stack[string]
    $stack.Push($rootNorm)
    while ($stack.Count -gt 0) {
        $current = $stack.Pop()
        $dirs = @(Get-ChildItem -LiteralPath $current -Directory -Force -ErrorAction SilentlyContinue)
        foreach ($d in $dirs) {
            $isPreserved = $false
            foreach ($pName in $PreservedNames) {
                if ($d.Name.Equals($pName, [System.StringComparison]::OrdinalIgnoreCase)) {
                    $isPreserved = $true
                    break
                }
            }
            if ($isPreserved) {
                $found.Add($d.FullName.Substring($prefixLen))
            }
            else {
                $stack.Push($d.FullName)
            }
        }
    }
    return $found.ToArray()
}

function Get-FileSha256 {
    param([Parameter(Mandatory = $true)][string]$Path)
    return (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant()
}

function Copy-FileEnsuringParent {
    param(
        [Parameter(Mandatory = $true)][string]$SourcePath,
        [Parameter(Mandatory = $true)][string]$DestPath
    )
    $parent = [System.IO.Path]::GetDirectoryName($DestPath)
    if ($parent -and (-not (Test-Path -LiteralPath $parent))) {
        New-Item -ItemType Directory -Path $parent -Force | Out-Null
    }
    Copy-Item -LiteralPath $SourcePath -Destination $DestPath -Force
}

function Remove-EmptyDirectories {
    param(
        [Parameter(Mandatory = $true)][string]$RootDir,
        [Parameter(Mandatory = $true)][string[]]$PreservedNames
    )
    if (-not (Test-Path -LiteralPath $RootDir -PathType Container)) {
        return
    }
    $rootNorm = Get-FullNormalizedPath -Path $RootDir
    $allDirs = @(Get-ChildItem -LiteralPath $rootNorm -Directory -Recurse -Force -ErrorAction SilentlyContinue |
        Sort-Object { $_.FullName.Length } -Descending)
    foreach ($d in $allDirs) {
        $rel = $d.FullName.Substring($rootNorm.Length + 1)
        if (Test-RelativePathHasExcludedSegment -RelativePath $rel -ExcludedNames $PreservedNames) {
            continue
        }
        $children = @(Get-ChildItem -LiteralPath $d.FullName -Force -ErrorAction SilentlyContinue)
        if ($children.Count -eq 0) {
            Remove-Item -LiteralPath $d.FullName -Force -ErrorAction SilentlyContinue
        }
    }
}

function Get-NewestCrateSourceUtc {
    param(
        [Parameter(Mandatory = $true)][string]$RepoRoot,
        [Parameter(Mandatory = $true)][string]$SkillSourceDir,
        [Parameter(Mandatory = $true)][string]$CrateDir
    )
    $newest = [DateTime]::MinValue

    $checkFiles = @(
        (Join-Path -Path $SkillSourceDir -ChildPath 'Cargo.toml'),
        (Join-Path -Path $SkillSourceDir -ChildPath 'Cargo.lock'),
        (Join-Path -Path $RepoRoot -ChildPath 'Cargo.toml'),
        (Join-Path -Path $RepoRoot -ChildPath 'Cargo.lock'),
        (Join-Path -Path $CrateDir -ChildPath 'Cargo.toml'),
        (Join-Path -Path $CrateDir -ChildPath 'build.rs')
    )
    $sharedRustDir = Join-Path -Path $SkillSourceDir -ChildPath 'rust'
    if (Test-Path -LiteralPath $sharedRustDir -PathType Container) {
        $sharedRs = @(Get-ChildItem -LiteralPath $sharedRustDir -Filter '*.rs' -File -ErrorAction SilentlyContinue)
        foreach ($sf in $sharedRs) {
            $checkFiles += $sf.FullName
        }
    }

    foreach ($f in $checkFiles) {
        if (Test-Path -LiteralPath $f -PathType Leaf) {
            $t = (Get-Item -LiteralPath $f).LastWriteTimeUtc
            if ($t -gt $newest) {
                $newest = $t
            }
        }
    }

    foreach ($sub in @('src', 'native_data')) {
        $subPath = Join-Path -Path $CrateDir -ChildPath $sub
        if (Test-Path -LiteralPath $subPath -PathType Container) {
            $subFiles = @(Get-ChildItem -LiteralPath $subPath -File -Recurse -ErrorAction SilentlyContinue)
            foreach ($sf in $subFiles) {
                if ($sf.LastWriteTimeUtc -gt $newest) {
                    $newest = $sf.LastWriteTimeUtc
                }
            }
        }
    }

    return $newest
}

function Get-RustBinaryAudit {
    param(
        [Parameter(Mandatory = $true)][string]$RepoRoot,
        [Parameter(Mandatory = $true)][string]$SkillSourceDir
    )
    $localBinDir = [System.IO.Path]::Combine($env:USERPROFILE, '.local', 'bin')
    $crates = @(
        @{ Name = 'ac-tools';         Dir = [System.IO.Path]::Combine($SkillSourceDir, 'rust', 'ac-tools') },
        @{ Name = 'cad-dxf-rs';       Dir = [System.IO.Path]::Combine($SkillSourceDir, 'rust', 'cad-dxf-rs') },
        @{ Name = 'photoshop-mcp-rs'; Dir = [System.IO.Path]::Combine($SkillSourceDir, 'rust', 'photoshop-mcp-rs') },
        @{ Name = 'sketchup-mcp-rs';  Dir = [System.IO.Path]::Combine($SkillSourceDir, 'mcp', 'sketchup') }
    )

    $results = New-Object System.Collections.Generic.List[object]
    foreach ($c in $crates) {
        $exeName = "$($c.Name).exe"
        $localExe = Join-Path -Path $localBinDir -ChildPath $exeName
        $distExe = [System.IO.Path]::Combine($c.Dir, 'dist', $exeName)

        $status = 'OK'
        $reason = 'Up to date'
        $version = ''

        $hasLocal = Test-Path -LiteralPath $localExe -PathType Leaf
        $hasDist = Test-Path -LiteralPath $distExe -PathType Leaf

        if (-not $hasLocal) {
            $status = 'MISSING'
            $reason = "Not installed at $localExe"
        }
        else {
            $binMtime = (Get-Item -LiteralPath $localExe).LastWriteTimeUtc
            $srcMtime = Get-NewestCrateSourceUtc -RepoRoot $RepoRoot -SkillSourceDir $SkillSourceDir -CrateDir $c.Dir
            if ($srcMtime -gt $binMtime) {
                $status = 'STALE'
                $reason = ('Source ({0:u}) is newer than binary ({1:u})' -f $srcMtime, $binMtime)
            }
            elseif (-not $hasDist) {
                $status = 'STALE'
                $reason = "Missing crate dist copy at $distExe"
            }
            else {
                $localHash = Get-FileSha256 -Path $localExe
                $distHash = Get-FileSha256 -Path $distExe
                if ($localHash -ne $distHash) {
                    $status = 'STALE'
                    $reason = 'Hash mismatch between ~/.local/bin and crate dist copy'
                }
            }
            try {
                $verLine = (& $localExe --version 2>$null | Select-Object -First 1)
                if ($LASTEXITCODE -eq 0 -and $verLine) {
                    $version = ([string]$verLine).Trim()
                }
            }
            catch {
                $version = ''
            }
        }

        $results.Add([PSCustomObject]@{
            Crate    = $c.Name
            ExeName  = $exeName
            LocalExe = $localExe
            DistExe  = $distExe
            Status   = $status
            Version  = $version
            Reason   = $reason
        })
    }
    return $results.ToArray()
}

$repoRoot = $PSScriptRoot
$sourceSkillDir = [System.IO.Path]::Combine($repoRoot, 'skills', $SkillName)
$sourceSkillMd = Join-Path -Path $sourceSkillDir -ChildPath 'SKILL.md'
if (-not (Test-Path -LiteralPath $sourceSkillMd -PathType Leaf)) {
    Write-Error "Source skill directory is invalid (SKILL.md missing): $sourceSkillDir"
    exit 1
}

$timestamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$backupRootBase = if (-not [string]::IsNullOrWhiteSpace($BackupDir)) {
    $BackupDir
}
else {
    $localAppData = if (-not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        $env:LOCALAPPDATA
    }
    else {
        [System.IO.Path]::Combine($env:USERPROFILE, 'AppData', 'Local')
    }
    [System.IO.Path]::Combine($localAppData, $SkillName, 'backups')
}
$backupSessionDir = Join-Path -Path $backupRootBase -ChildPath $timestamp

$explicitAll = ($Client -contains 'all')
$targetClientNames = New-Object System.Collections.Generic.List[string]
if ($explicitAll) {
    foreach ($cName in $AllClients) {
        $info = Get-ClientTargetInfo -ClientName $cName
        if ((Test-Path -LiteralPath $info.SkillDir) -or (Test-Path -LiteralPath $info.BaseDir)) {
            $targetClientNames.Add($cName)
        }
    }
    if ($targetClientNames.Count -eq 0) {
        foreach ($cName in $AllClients) {
            $targetClientNames.Add($cName)
        }
    }
}
else {
    foreach ($cName in $Client) {
        if (-not $targetClientNames.Contains($cName)) {
            $targetClientNames.Add($cName)
        }
    }
}

Write-Host ('=== {0} Windows Installer ===' -f $SkillName)
Write-Host ('Source     : {0}' -f $sourceSkillDir)
Write-Host ('Mode       : {0}' -f ($(if ($DryRun) { 'DRY-RUN (no disk changes)' } else { 'APPLY' })))
Write-Host ('Clients    : {0}' -f ($targetClientNames -join ', '))
Write-Host ('BackupDir  : {0}' -f $backupSessionDir)
Write-Host ('Preserved  : {0}' -f ($PreservedDirNames -join ', '))
Write-Host ''

$sourceFiles = Get-TrackedFileMap -RootDir $sourceSkillDir -ExcludedDirNames $IgnoredSourceDirNames
Write-Host ('Tracked source files: {0}' -f $sourceFiles.Count)
Write-Host ''

foreach ($cName in $targetClientNames) {
    $info = Get-ClientTargetInfo -ClientName $cName
    $destDir = $info.SkillDir

    if (Test-SameOrNestedPath -PathA $sourceSkillDir -PathB $destDir) {
        Write-Error ("Refusing to sync overlapping paths: source='{0}', dest='{1}'" -f $sourceSkillDir, $destDir)
        exit 1
    }

    $destExists = Test-Path -LiteralPath $destDir -PathType Container
    $destFiles = Get-TrackedFileMap -RootDir $destDir -ExcludedDirNames $PreservedDirNames
    $preservedFound = @(Find-PreservedDirs -RootDir $destDir -PreservedNames $PreservedDirNames)

    $toAdd = New-Object System.Collections.Generic.List[string]
    $toUpdate = New-Object System.Collections.Generic.List[string]
    $toDelete = New-Object System.Collections.Generic.List[string]
    $unchangedCount = 0

    foreach ($rel in ($sourceFiles.Keys | Sort-Object)) {
        if (-not $destFiles.ContainsKey($rel)) {
            $toAdd.Add($rel)
        }
        else {
            $srcHash = Get-FileSha256 -Path $sourceFiles[$rel]
            $dstHash = Get-FileSha256 -Path $destFiles[$rel]
            if ($srcHash -ne $dstHash) {
                $toUpdate.Add($rel)
            }
            else {
                $unchangedCount++
            }
        }
    }

    foreach ($rel in ($destFiles.Keys | Sort-Object)) {
        if (-not $sourceFiles.ContainsKey($rel)) {
            $toDelete.Add($rel)
        }
    }

    $hasChanges = ($toAdd.Count -gt 0) -or ($toUpdate.Count -gt 0) -or ($toDelete.Count -gt 0)
    $clientBackupDir = Join-Path -Path $backupSessionDir -ChildPath $cName

    Write-Host ('--- Client: {0} ---' -f $cName)
    Write-Host ('  Destination : {0} ({1})' -f $destDir, ($(if ($destExists) { 'existing' } else { 'new install' })))
    Write-Host ('  Changes     : +{0} add, ~{1} update, -{2} delete, ={3} unchanged' -f $toAdd.Count, $toUpdate.Count, $toDelete.Count, $unchangedCount)

    if ($preservedFound.Count -gt 0) {
        Write-Host ('  Preserved   : {0}' -f ($preservedFound -join ', '))
    }
    else {
        Write-Host '  Preserved   : (none currently present; .venv, node_modules, dist, target will be kept on future updates)'
    }

    if ($destExists -and $hasChanges) {
        Write-Host ('  Backup path : {0}' -f $clientBackupDir)
    }

    $previewLimit = 10
    if ($toAdd.Count -gt 0) {
        $sample = $toAdd | Select-Object -First $previewLimit
        foreach ($rel in $sample) {
            Write-Host ('    [ADD]    {0}' -f $rel)
        }
        if ($toAdd.Count -gt $previewLimit) {
            Write-Host ('    ... and {0} more added file(s)' -f ($toAdd.Count - $previewLimit))
        }
    }
    if ($toUpdate.Count -gt 0) {
        $sample = $toUpdate | Select-Object -First $previewLimit
        foreach ($rel in $sample) {
            Write-Host ('    [UPDATE] {0}' -f $rel)
        }
        if ($toUpdate.Count -gt $previewLimit) {
            Write-Host ('    ... and {0} more updated file(s)' -f ($toUpdate.Count - $previewLimit))
        }
    }
    if ($toDelete.Count -gt 0) {
        $sample = $toDelete | Select-Object -First $previewLimit
        foreach ($rel in $sample) {
            Write-Host ('    [DELETE] {0}' -f $rel)
        }
        if ($toDelete.Count -gt $previewLimit) {
            Write-Host ('    ... and {0} more deleted file(s)' -f ($toDelete.Count - $previewLimit))
        }
    }

    if (-not $DryRun) {
        if ($destExists -and $hasChanges) {
            Write-Host ('  Backing up existing tracked files to {0} ...' -f $clientBackupDir)
            New-Item -ItemType Directory -Path $clientBackupDir -Force | Out-Null
            foreach ($rel in $destFiles.Keys) {
                $bkTarget = Join-Path -Path $clientBackupDir -ChildPath $rel
                Copy-FileEnsuringParent -SourcePath $destFiles[$rel] -DestPath $bkTarget
            }
        }

        if (-not $destExists) {
            New-Item -ItemType Directory -Path $destDir -Force | Out-Null
        }

        foreach ($rel in $toAdd) {
            $dstPath = Join-Path -Path $destDir -ChildPath $rel
            Copy-FileEnsuringParent -SourcePath $sourceFiles[$rel] -DestPath $dstPath
        }
        foreach ($rel in $toUpdate) {
            $dstPath = Join-Path -Path $destDir -ChildPath $rel
            Copy-FileEnsuringParent -SourcePath $sourceFiles[$rel] -DestPath $dstPath
        }
        foreach ($rel in $toDelete) {
            $dstPath = Join-Path -Path $destDir -ChildPath $rel
            if (Test-Path -LiteralPath $dstPath -PathType Leaf) {
                Remove-Item -LiteralPath $dstPath -Force
            }
        }
        if ($toDelete.Count -gt 0) {
            Remove-EmptyDirectories -RootDir $destDir -PreservedNames $PreservedDirNames
        }
        Write-Host '  Sync complete.'
    }
    Write-Host ''
}

Write-Host '=== Native Rust Binary Status ==='
$auditRows = @(Get-RustBinaryAudit -RepoRoot $repoRoot -SkillSourceDir $sourceSkillDir)
$needsBuild = New-Object System.Collections.Generic.List[string]
foreach ($row in $auditRows) {
    $verDisplay = if ($row.Version) { " [$($row.Version)]" } else { '' }
    Write-Host ('  {0,-20} {1,-8}{2} - {3}' -f $row.ExeName, $row.Status, $verDisplay, $row.Reason)
    if ($row.Status -ne 'OK') {
        $needsBuild.Add($row.Crate)
    }
}

$buildScript = Join-Path -Path $repoRoot -ChildPath 'build_all.ps1'
if ($needsBuild.Count -gt 0) {
    Write-Host ''
    $crateList = $needsBuild -join ','
    if ($DryRun) {
        Write-Host ('[DRY-RUN] Missing or stale Rust binaries detected ({0}).' -f $crateList)
        Write-Host ('          Run: powershell -NoProfile -ExecutionPolicy Bypass -File "{0}"' -f $buildScript)
    }
    elseif ($SkipBuild) {
        Write-Host ('[SKIP-BUILD] Missing or stale Rust binaries ({0}); -SkipBuild specified.' -f $crateList)
        Write-Host ('             Rebuild later with: powershell -NoProfile -ExecutionPolicy Bypass -File "{0}"' -f $buildScript)
    }
    elseif (Test-Path -LiteralPath $buildScript -PathType Leaf) {
        Write-Host ('==> Rebuilding missing/stale Rust binaries via build_all.ps1 ({0}) ...' -f $crateList)
        & $buildScript -Crates ($needsBuild.ToArray())
        if ($LASTEXITCODE -ne 0) {
            Write-Error "build_all.ps1 failed with exit code $LASTEXITCODE."
            exit $LASTEXITCODE
        }
    }
    else {
        Write-Warning "build_all.ps1 not found at $buildScript; build Rust binaries manually."
    }
}
else {
    Write-Host ''
    Write-Host 'All 4 native Windows Rust binaries are present and up to date.'
}

if ($DryRun) {
    Write-Host ''
    Write-Host 'DRY_RUN_OK: No files were modified.'
}

exit 0
