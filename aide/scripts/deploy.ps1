<#
.SYNOPSIS
    AIDE toolbar wrapper to deploy GitQuay to the Stable or QA release channel.

.DESCRIPTION
    Computes the next semantic version from package.json and existing git tags,
    then delegates to scripts/release.ps1 to bump manifests, update CHANGELOG.md,
    commit, tag, push, and create the draft GitHub Release (triggering CI signing/publish).
#>

param(
    [Parameter(Mandatory = $true)]
    [ValidateSet("stable", "qa")]
    [string]$Channel,

    [switch]$DryRun
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
Set-Location $RepoRoot

function Get-GitOutput {
    param([string[]]$GitArgs, [switch]$AllowFailure)
    $prevPref = $ErrorActionPreference
    try {
        if ($AllowFailure) { $ErrorActionPreference = "Continue" }
        $out = & git -c core.quotePath=false -c color.ui=never @GitArgs 2>$null
        $code = $LASTEXITCODE
        if (-not $AllowFailure -and $code -ne 0) {
            throw "git $($GitArgs -join ' ') failed with exit code $code"
        }
        return @($out)
    } finally {
        $ErrorActionPreference = $prevPref
    }
}

# Fetch tags best-effort so version calculation sees remote releases too
[void](Get-GitOutput -GitArgs @("fetch", "--tags", "origin") -AllowFailure)

$pkgPath = Join-Path $RepoRoot "package.json"
if (-not (Test-Path $pkgPath)) {
    throw "package.json not found at $pkgPath"
}
$pkg = Get-Content -Path $pkgPath -Raw -Encoding UTF8 | ConvertFrom-Json
$currentRaw = [string]$pkg.version
if ($currentRaw -notmatch '^([0-9]+)\.([0-9]+)\.([0-9]+)(?:-(.+))?$') {
    throw "Unsupported version format in package.json: '$currentRaw'"
}

$major = [int]$Matches[1]
$minor = [int]$Matches[2]
$patch = [int]$Matches[3]

$allTags = @(Get-GitOutput -GitArgs @("tag", "-l", "v*") -AllowFailure | ForEach-Object { $_.Trim() } | Where-Object { $_ -ne "" })
$tagSet = New-Object 'System.Collections.Generic.HashSet[string]'
foreach ($t in $allTags) { [void]$tagSet.Add($t) }

$nextVersion = ""
if ($Channel -eq "stable") {
    while ($tagSet.Contains("v$major.$minor.$patch")) {
        $patch++
    }
    $nextVersion = "$major.$minor.$patch"
} else {
    # QA prerelease targets the next unreleased stable base version
    while ($tagSet.Contains("v$major.$minor.$patch")) {
        $patch++
    }
    $base = "$major.$minor.$patch"
    $maxQa = 0
    $qaRegex = "^v$([regex]::Escape($base))-qa\.([0-9]+)$"
    foreach ($t in $allTags) {
        if ($t -match $qaRegex) {
            $n = [int]$Matches[1]
            if ($n -gt $maxQa) { $maxQa = $n }
        }
    }
    $nextVersion = "$base-qa.$($maxQa + 1)"
}

Write-Host "=== GitQuay Deploy ($($Channel.ToUpperInvariant())) ===" -ForegroundColor Cyan
Write-Host "Current package.json version: $currentRaw"
Write-Host "Next $Channel version:        $nextVersion"
Write-Host ""

$releaseScript = Join-Path $RepoRoot "scripts\release.ps1"
$releaseArgs = @("--channel", $Channel, "--version", $nextVersion)
if ($DryRun) {
    $releaseArgs += "--dry-run"
}

& powershell -NoProfile -ExecutionPolicy Bypass -File $releaseScript @releaseArgs
exit $LASTEXITCODE
