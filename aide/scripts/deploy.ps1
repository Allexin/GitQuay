<#
.SYNOPSIS
    AIDE toolbar wrapper to deploy GitQuay to the Stable or QA release channel.

.DESCRIPTION
    Computes the next semantic version from package.json and existing git tags,
    delegates to scripts/release.ps1 to bump manifests, update CHANGELOG.md,
    commit, tag, push, and create the draft GitHub Release, and then streams
    GitHub Actions build/sign/publish progress until the release is published
    (exiting non-zero if CI fails).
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

function Watch-ReleaseWorkflow {
    param(
        [Parameter(Mandatory = $true)]
        [string]$TagName
    )

    Write-Host ""
    Write-Host "=== Waiting for GitHub Actions ('Release GitQuay') for $TagName ===" -ForegroundColor Cyan

    $runId = $null
    $runUrl = $null
    $deadline = (Get-Date).AddSeconds(120)
    while ((Get-Date) -lt $deadline) {
        $raw = & gh run list --workflow "release.yml" --limit 10 --json databaseId,headBranch,status,url 2>$null
        if ($LASTEXITCODE -eq 0 -and -not [string]::IsNullOrWhiteSpace(($raw -join ""))) {
            $runs = ($raw -join "`n") | ConvertFrom-Json
            $match = $runs | Where-Object { $_.headBranch -eq $TagName } | Select-Object -First 1
            if ($match) {
                $runId = [string]$match.databaseId
                $runUrl = [string]$match.url
                break
            }
        }
        Start-Sleep -Seconds 3
    }

    if (-not $runId) {
        Write-Error "Timed out waiting for GitHub Actions workflow run for tag $TagName."
        exit 1
    }

    Write-Host "Workflow run #$runId started: $runUrl" -ForegroundColor Cyan

    $lastJobState = @{}
    while ($true) {
        $viewRaw = & gh run view $runId --json status,conclusion,jobs 2>$null
        if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace(($viewRaw -join ""))) {
            Write-Host "[$(Get-Date -Format 'HH:mm:ss')] Transient error querying run #$runId, retrying..."
            Start-Sleep -Seconds 10
            continue
        }

        $info = ($viewRaw -join "`n") | ConvertFrom-Json
        $ts = Get-Date -Format "HH:mm:ss"

        foreach ($job in $info.jobs) {
            $jName = [string]$job.name
            $jStatus = [string]$job.status
            $jConc = if ($job.conclusion) { [string]$job.conclusion } else { "" }

            $activeStep = ""
            if ($jStatus -eq "in_progress" -and $job.steps) {
                $cur = $job.steps | Where-Object { $_.status -eq "in_progress" } | Select-Object -First 1
                if ($cur) { $activeStep = " -> $($cur.name)" }
            }

            $sig = "$jStatus|$jConc|$activeStep"
            if ($lastJobState[$jName] -ne $sig) {
                $lastJobState[$jName] = $sig
                $label = if ($jConc) { "$jStatus ($jConc)" } else { "$jStatus$activeStep" }
                $color = switch ($jConc) {
                    "success" { "Green" }
                    "failure" { "Red" }
                    "cancelled" { "Yellow" }
                    default { "Gray" }
                }
                Write-Host "[$ts] [$jName] $label" -ForegroundColor $color
            }
        }

        if ($info.status -eq "completed") {
            Write-Host ""
            if ($info.conclusion -eq "success") {
                Write-Host "=== Release $TagName PUBLISHED ===" -ForegroundColor Green
                $relRaw = & gh release view $TagName --json url,isDraft,isPrerelease,assets 2>$null
                if ($LASTEXITCODE -eq 0 -and -not [string]::IsNullOrWhiteSpace(($relRaw -join ""))) {
                    $rel = ($relRaw -join "`n") | ConvertFrom-Json
                    Write-Host "Release URL: $($rel.url)" -ForegroundColor Green
                    Write-Host "Assets ($($rel.assets.Count)):" -ForegroundColor Cyan
                    foreach ($a in $rel.assets) {
                        $mb = [math]::Round(($a.size / 1MB), 2)
                        Write-Host "  - $($a.name) ($mb MB)"
                    }
                }
                return 0
            } else {
                Write-Host "=== Release workflow FAILED (conclusion: $($info.conclusion)) ===" -ForegroundColor Red
                Write-Host "Inspect full logs: $runUrl" -ForegroundColor Red
                $failedJobs = $info.jobs | Where-Object { $_.conclusion -eq "failure" }
                foreach ($fj in $failedJobs) {
                    [Console]::Error.WriteLine("Job failed: $($fj.name)")
                }
                return 1
            }
        }

        Start-Sleep -Seconds 10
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

$tagName = "v$nextVersion"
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
if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
}

if ($DryRun) {
    Write-Host "(Dry run: skipped waiting for GitHub Actions workflow.)" -ForegroundColor Yellow
    exit 0
}

$watchExit = Watch-ReleaseWorkflow -TagName $tagName
exit $watchExit
