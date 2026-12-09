<#
.SYNOPSIS
    Prepares and publishes a GitQuay Stable or QA release.

.DESCRIPTION
    Bumps version manifests (src-tauri/tauri.conf.json, src-tauri/Cargo.toml, package.json),
    prepends release notes to CHANGELOG.md, commits with the AIDE co-author trailer, creates an
    annotated tag (v<version>), pushes to origin, and creates a draft GitHub Release via `gh release`
    so GitHub Actions can build, sign, verify, upload all assets + latest.json, and publish atomically.

    Supports both POSIX-style flags (--channel, --version, --notes-file, --dry-run, --skip-push)
    and PowerShell-style parameters (-Channel, -Version, -NotesFile, -DryRun, -SkipPush).

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts/release.ps1 --channel stable --version 1.0.0 --notes-file notes.md --dry-run

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts/release.ps1 --channel qa --version 1.0.0-qa.1 --notes-file notes.md
#>

$ErrorActionPreference = "Stop"

$Channel = $null
$Version = $null
$NotesFile = $null
$DryRun = $false
$SkipPush = $false
$ShowHelp = $false

$i = 0
while ($i -lt $args.Count) {
    $arg = [string]$args[$i]
    switch -Regex ($arg) {
        '^(--channel|-Channel)$' {
            if ($i + 1 -ge $args.Count) { throw "Missing value for $arg" }
            $i++
            $Channel = [string]$args[$i]
        }
        '^--channel=(.+)$' {
            $Channel = $Matches[1]
        }
        '^(--version|-Version)$' {
            if ($i + 1 -ge $args.Count) { throw "Missing value for $arg" }
            $i++
            $Version = [string]$args[$i]
        }
        '^--version=(.+)$' {
            $Version = $Matches[1]
        }
        '^(--notes-file|-NotesFile)$' {
            if ($i + 1 -ge $args.Count) { throw "Missing value for $arg" }
            $i++
            $NotesFile = [string]$args[$i]
        }
        '^--notes-file=(.+)$' {
            $NotesFile = $Matches[1]
        }
        '^(--dry-run|-DryRun)$' {
            $DryRun = $true
        }
        '^(--skip-push|-SkipPush)$' {
            $SkipPush = $true
        }
        '^(--help|-h|-Help)$' {
            $ShowHelp = $true
        }
        default {
            throw "Unknown argument: $arg. Use --help for usage."
        }
    }
    $i++
}

if ($ShowHelp) {
    Write-Host "Usage: scripts/release.ps1 --channel <stable|qa> --version <ver> [--notes-file <changelog.md>] [--dry-run] [--skip-push]"
    exit 0
}

if ([string]::IsNullOrWhiteSpace($Channel)) {
    throw "Missing required argument: --channel <stable|qa>"
}
$Channel = $Channel.Trim().ToLowerInvariant()
if ($Channel -ne "stable" -and $Channel -ne "qa") {
    throw "Invalid --channel '$Channel'. Expected 'stable' or 'qa'."
}

if ([string]::IsNullOrWhiteSpace($Version)) {
    throw "Missing required argument: --version <ver>"
}

$CleanVersion = $Version.Trim()
if ($CleanVersion.StartsWith("v")) {
    $CleanVersion = $CleanVersion.Substring(1)
}

if ($Channel -eq "stable") {
    if ($CleanVersion -notmatch '^[0-9]+\.[0-9]+\.[0-9]+$') {
        throw "Stable channel version '$Version' must match MAJOR.MINOR.PATCH (e.g. 1.0.0)."
    }
} else {
    if ($CleanVersion -notmatch '^[0-9]+\.[0-9]+\.[0-9]+-[A-Za-z0-9.-]+$') {
        throw "QA channel version '$Version' must include a prerelease suffix (e.g. 1.0.0-qa.1)."
    }
}

$TagName = "v$CleanVersion"
$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

$TauriConfPath = Join-Path $Root "src-tauri\tauri.conf.json"
$CargoTomlPath = Join-Path $Root "src-tauri\Cargo.toml"
$PackageJsonPath = Join-Path $Root "package.json"
$ChangelogPath = Join-Path $Root "CHANGELOG.md"

foreach ($requiredFile in @($TauriConfPath, $CargoTomlPath, $PackageJsonPath)) {
    if (-not (Test-Path $requiredFile)) {
        throw "Required manifest file not found: $requiredFile"
    }
}

function Invoke-Git {
    param(
        [string[]]$GitArgs,
        [switch]$AllowFailure
    )
    $prevLcAll = $env:LC_ALL
    $prevPrompt = $env:GIT_TERMINAL_PROMPT
    $prevEditor = $env:GIT_EDITOR
    $prevPref = $ErrorActionPreference
    try {
        $env:LC_ALL = "C"
        $env:GIT_TERMINAL_PROMPT = "0"
        $env:GIT_EDITOR = "true"
        $fullArgs = @("-c", "core.quotePath=false", "-c", "color.ui=never") + $GitArgs
        if ($AllowFailure) {
            $ErrorActionPreference = "Continue"
            $output = & git @fullArgs 2>$null
        } else {
            $output = & git @fullArgs
        }
        $code = $LASTEXITCODE
        if (-not $AllowFailure -and $code -ne 0) {
            throw "git $($GitArgs -join ' ') failed with exit code $code"
        }
        return [pscustomobject]@{
            ExitCode = $code
            Output = $output
        }
    } finally {
        $ErrorActionPreference = $prevPref
        if ($null -eq $prevLcAll) { Remove-Item Env:LC_ALL -ErrorAction SilentlyContinue } else { $env:LC_ALL = $prevLcAll }
        if ($null -eq $prevPrompt) { Remove-Item Env:GIT_TERMINAL_PROMPT -ErrorAction SilentlyContinue } else { $env:GIT_TERMINAL_PROMPT = $prevPrompt }
        if ($null -eq $prevEditor) { Remove-Item Env:GIT_EDITOR -ErrorAction SilentlyContinue } else { $env:GIT_EDITOR = $prevEditor }
    }
}

function Invoke-GitAddNulPathspecs {
    param(
        [string[]]$Paths
    )
    $gitCmd = (Get-Command git -ErrorAction Stop).Source
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $gitCmd
    $psi.WorkingDirectory = $Root
    $psi.Arguments = "-c core.quotePath=false -c color.ui=never add --pathspec-from-file=- --pathspec-file-nul"
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    if ($psi.PSObject.Properties['StandardInputEncoding']) {
        $psi.StandardInputEncoding = $utf8NoBom
    }
    $psi.EnvironmentVariables["LC_ALL"] = "C"
    $psi.EnvironmentVariables["GIT_TERMINAL_PROMPT"] = "0"
    $psi.EnvironmentVariables["GIT_EDITOR"] = "true"

    $proc = New-Object System.Diagnostics.Process
    $proc.StartInfo = $psi

    # In Windows PowerShell 5.1 (.NET Framework), Process.Start() wraps StandardInput with a
    # StreamWriter using [Console]::InputEncoding and immediately sets AutoFlush = $true.
    # When the console code page is 65001 (UTF-8, e.g. on GitHub Actions windows-latest),
    # [Console]::InputEncoding is UTF8Encoding($true) and emits a 3-byte UTF-8 BOM (EF BB BF)
    # into stdin before any bytes are written. Force a BOM-less UTF8Encoding across Start().
    $savedInputEncoding = $null
    $changedInputEncoding = $false
    try {
        try {
            $savedInputEncoding = [Console]::InputEncoding
            [Console]::InputEncoding = $utf8NoBom
            $changedInputEncoding = $true
        } catch {
            # Headless environments without a console handle cannot change console CP and do not emit a UTF-8 BOM.
        }
        [void]$proc.Start()
    } finally {
        if ($changedInputEncoding -and $null -ne $savedInputEncoding) {
            try {
                [Console]::InputEncoding = $savedInputEncoding
            } catch {
            }
        }
    }

    $payload = ($Paths -join "`0") + "`0"
    $bytes = $utf8NoBom.GetBytes($payload)
    $proc.StandardInput.BaseStream.Write($bytes, 0, $bytes.Length)
    $proc.StandardInput.BaseStream.Flush()
    $proc.StandardInput.BaseStream.Close()
    $stdoutTask = $proc.StandardOutput.ReadToEndAsync()
    $stderr = $proc.StandardError.ReadToEnd()
    $proc.WaitForExit()
    [void]$stdoutTask.Result
    if ($proc.ExitCode -ne 0) {
        throw "git add --pathspec-from-file=- --pathspec-file-nul failed (exit $($proc.ExitCode)): $stderr"
    }
}

# Read or draft release notes
$ReleaseNotes = ""
$TempNotesFile = $null
if (-not [string]::IsNullOrWhiteSpace($NotesFile)) {
    if (-not (Test-Path $NotesFile)) {
        throw "Notes file not found: $NotesFile"
    }
    $ReleaseNotes = (Get-Content -Path $NotesFile -Raw -Encoding UTF8).Trim()
    if ([string]::IsNullOrWhiteSpace($ReleaseNotes)) {
        throw "Notes file '$NotesFile' is empty."
    }
} else {
    $desc = Invoke-Git -GitArgs @("describe", "--tags", "--abbrev=0") -AllowFailure
    $LastTag = ($desc.Output -join "").Trim()
    if ($desc.ExitCode -eq 0 -and -not [string]::IsNullOrWhiteSpace($LastTag)) {
        $LogLines = (Invoke-Git -GitArgs @("log", "$LastTag..HEAD", "--pretty=format:- %s (%h)")).Output
    } else {
        $LogLines = (Invoke-Git -GitArgs @("log", "-n", "20", "--pretty=format:- %s (%h)")).Output
    }
    if ($LogLines) {
        $ReleaseNotes = ($LogLines -join "`n").Trim()
    } else {
        $ReleaseNotes = "- Release $TagName"
    }
}

# Validate git working tree cleanliness via machine-readable porcelain v2 -z
$StatusRes = Invoke-Git -GitArgs @("status", "--porcelain=v2", "-z")
$StatusJoined = ($StatusRes.Output -join "")
if ($StatusJoined.Length -gt 0) {
    if ($DryRun) {
        Write-Warning "Working tree has uncommitted changes (allowed during --dry-run)."
    } else {
        throw "Working tree is not clean. Commit or clean changes before releasing."
    }
}

$ExistingTag = (Invoke-Git -GitArgs @("tag", "-l", $TagName)).Output
if (-not [string]::IsNullOrWhiteSpace(($ExistingTag -join ""))) {
    if ($DryRun) {
        Write-Warning "Git tag '$TagName' already exists locally."
    } else {
        throw "Git tag '$TagName' already exists."
    }
}

$ReleaseDate = (Get-Date).ToUniversalTime().ToString("yyyy-MM-dd")
$ChannelLabel = if ($Channel -eq "qa") { "QA" } else { "Stable" }
$ChangelogSection = "## [$TagName] - $ReleaseDate ($ChannelLabel)`n`n$ReleaseNotes"
$CommitMessage = "release: $TagName ($Channel)`n`nCo-Authored-By: AIDE <aide@basov.link>"

$ReleaseTitle = if ($Channel -eq "qa") { "GitQuay $TagName (QA)" } else { "GitQuay $TagName" }
# Always create the GitHub Release as a draft first; GitHub Actions (.github/workflows/release.yml)
# uploads verified signed binaries + latest.json and atomically publishes the release.
$GhReleaseArgs = @("release", "create", $TagName, "--title", $ReleaseTitle, "--draft")
if ($Channel -eq "qa") {
    $GhReleaseArgs += "--prerelease"
}

$UpdaterEndpoint = if ($Channel -eq "qa") {
    "https://github.com/Allexin/GitQuay/releases/download/qa/latest.json"
} else {
    "https://github.com/Allexin/GitQuay/releases/latest/download/latest.json"
}

if ($DryRun) {
    Write-Host "=== GitQuay Release Dry Run ===" -ForegroundColor Cyan
    Write-Host "Channel:          $Channel"
    Write-Host "Version:          $CleanVersion"
    Write-Host "Tag:              $TagName"
    Write-Host "Updater Endpoint: $UpdaterEndpoint"
    Write-Host ""
    Write-Host "Manifests to bump:" -ForegroundColor Yellow
    Write-Host "  - src-tauri/tauri.conf.json -> version = `"$CleanVersion`""
    Write-Host "  - src-tauri/Cargo.toml      -> [package] version = `"$CleanVersion`""
    Write-Host "  - package.json              -> version = `"$CleanVersion`""
    Write-Host "  - CHANGELOG.md              -> prepend section:"
    Write-Host $ChangelogSection
    Write-Host ""
    Write-Host "Planned commit message:" -ForegroundColor Yellow
    Write-Host $CommitMessage
    Write-Host ""
    Write-Host "Planned tag command:" -ForegroundColor Yellow
    Write-Host "  git tag -a $TagName -m `"$ReleaseTitle`""
    Write-Host ""
    Write-Host "Planned publish command (draft until CI uploads signed assets + latest.json):" -ForegroundColor Yellow
    Write-Host "  git push origin HEAD"
    Write-Host "  git push origin $TagName"
    Write-Host "  gh $($GhReleaseArgs -join ' ') --notes-file <notes-file>"
    Write-Host ""
    Write-Host "Dry run complete. Zero files modified." -ForegroundColor Green
    exit 0
}

function Update-JsonVersion {
    param(
        [string]$FilePath,
        [string]$NewVersion
    )
    $raw = Get-Content -Path $FilePath -Raw -Encoding UTF8
    $regex = [regex]'(?m)^(\s*"version"\s*:\s*")([^"]+)(")'
    if (-not $regex.IsMatch($raw)) {
        throw "Could not locate top-level version field in $FilePath"
    }
    $updated = $regex.Replace($raw, "`${1}$NewVersion`${3}", 1)
    [System.IO.File]::WriteAllText($FilePath, $updated, (New-Object System.Text.UTF8Encoding($false)))
}

function Update-CargoPackageVersion {
    param(
        [string]$FilePath,
        [string]$NewVersion
    )
    $lines = Get-Content -Path $FilePath -Encoding UTF8
    $inPackage = $false
    $replaced = $false
    for ($idx = 0; $idx -lt $lines.Count; $idx++) {
        $line = $lines[$idx]
        if ($line -match '^\s*\[(.+)\]\s*$') {
            $inPackage = ($Matches[1].Trim() -eq "package")
        } elseif ($inPackage -and -not $replaced -and $line -match '^(\s*version\s*=\s*")([^"]+)(".*)$') {
            $lines[$idx] = "$($Matches[1])$NewVersion$($Matches[3])"
            $replaced = $true
        }
    }
    if (-not $replaced) {
        throw "Could not locate [package] version in $FilePath"
    }
    $content = ($lines -join "`n") + "`n"
    [System.IO.File]::WriteAllText($FilePath, $content, (New-Object System.Text.UTF8Encoding($false)))
}

function Update-Changelog {
    param(
        [string]$FilePath,
        [string]$SectionText
    )
    $header = "# Changelog`n`nAll notable changes to GitQuay are documented in this file.`n"
    if (-not (Test-Path $FilePath)) {
        $content = "$header`n$SectionText`n"
    } else {
        $existing = (Get-Content -Path $FilePath -Raw -Encoding UTF8).Replace("`r`n", "`n")
        if ($existing -match '(?m)^## \[') {
            $match = [regex]::Match($existing, '(?m)^## \[')
            $prefix = $existing.Substring(0, $match.Index).TrimEnd()
            $rest = $existing.Substring($match.Index)
            $content = "$prefix`n`n$SectionText`n`n$rest"
        } else {
            $content = $existing.TrimEnd() + "`n`n$SectionText`n"
        }
    }
    [System.IO.File]::WriteAllText($FilePath, $content, (New-Object System.Text.UTF8Encoding($false)))
}

Write-Host "Bumping manifests to $CleanVersion ($Channel)..." -ForegroundColor Cyan
Update-JsonVersion -FilePath $TauriConfPath -NewVersion $CleanVersion
Update-CargoPackageVersion -FilePath $CargoTomlPath -NewVersion $CleanVersion
Update-JsonVersion -FilePath $PackageJsonPath -NewVersion $CleanVersion
Update-Changelog -FilePath $ChangelogPath -SectionText $ChangelogSection

Invoke-GitAddNulPathspecs -Paths @("src-tauri/tauri.conf.json", "src-tauri/Cargo.toml", "package.json", "CHANGELOG.md")
[void](Invoke-Git -GitArgs @("commit", "-m", "release: $TagName ($Channel)", "-m", "Co-Authored-By: AIDE <aide@basov.link>"))
[void](Invoke-Git -GitArgs @("tag", "-a", $TagName, "-m", $ReleaseTitle))

if ($SkipPush) {
    Write-Host "Created local release commit and tag $TagName (--skip-push set)." -ForegroundColor Green
    exit 0
}

$ghCmd = Get-Command gh -ErrorAction SilentlyContinue
if (-not $ghCmd) {
    throw "GitHub CLI 'gh' is required to publish the GitHub Release. Install gh or rerun with --skip-push."
}

[void](Invoke-Git -GitArgs @("push", "origin", "HEAD"))
[void](Invoke-Git -GitArgs @("push", "origin", $TagName))

$EffectiveNotesPath = $NotesFile
if ([string]::IsNullOrWhiteSpace($EffectiveNotesPath)) {
    $TempNotesFile = [System.IO.Path]::GetTempFileName()
    [System.IO.File]::WriteAllText($TempNotesFile, $ReleaseNotes, (New-Object System.Text.UTF8Encoding($false)))
    $EffectiveNotesPath = $TempNotesFile
}

try {
    $GhReleaseArgs += @("--notes-file", $EffectiveNotesPath)
    & gh @GhReleaseArgs
    if ($LASTEXITCODE -ne 0) { throw "gh release create failed" }
} finally {
    if ($TempNotesFile -and (Test-Path $TempNotesFile)) {
        Remove-Item -Force $TempNotesFile
    }
}

Write-Host "Created draft GitHub Release for GitQuay $TagName ($Channel). GitHub Actions will build, sign, verify, attach latest.json, and publish automatically." -ForegroundColor Green
