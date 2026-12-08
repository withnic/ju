<#
Release or bump the app version.
  pwsh ./release.ps1 patch        # on main: bump, commit, tag, and push v<version>
  pwsh ./release.ps1 minor        # on main: bump minor, commit, tag, and push
  pwsh ./release.ps1 major        # on main: bump major, commit, tag, and push
  pwsh ./release.ps1 bump patch   # on a branch: bump and commit for a pull request
  pwsh ./release.ps1 tag          # on main after a PR bump: create and push v<version>
Running patch|minor|major on main updates src-tauri/tauri.conf.json, the
workspace Cargo.toml and Cargo.lock, commits, creates v<version>, and pushes
main and the tag atomically to start the Release workflow. If you prefer a pull
request workflow, run bump on a branch, merge the PR, and run tag on main.
#>
param(
    [Parameter(Mandatory = $true, Position = 0)]
    [ValidateSet('patch', 'minor', 'major', 'bump', 'tag')]
    [string]$Command,
    [Parameter(Position = 1)]
    [ValidateSet('patch', 'minor', 'major')]
    [string]$Part
)
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath $PSScriptRoot
$configPath = 'src-tauri/tauri.conf.json'
$cargoPath = 'Cargo.toml'
$configPattern = '(?m)^  "version": "(\d+\.\d+\.\d+)",'
$cargoPattern = '(?m)^version = "(\d+\.\d+\.\d+)"'
$utf8 = New-Object System.Text.UTF8Encoding($false)
function Invoke-Checked([string]$File, [string[]]$Arguments) {
    & $File @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$File $($Arguments -join ' ') failed (exit $LASTEXITCODE)"
    }
}
function Get-GitOutput([string[]]$Arguments) {
    $output = & git @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "git $($Arguments -join ' ') failed (exit $LASTEXITCODE)"
    }
    return $output
}
function Read-Text([string]$Path) {
    return [IO.File]::ReadAllText((Join-Path $PSScriptRoot $Path), $utf8)
}
function Write-Text([string]$Path, [string]$Text) {
    [IO.File]::WriteAllText((Join-Path $PSScriptRoot $Path), $Text, $utf8)
}
function Get-FileVersion([string]$Path, [string]$Pattern) {
    $found = [regex]::Matches((Read-Text $Path), $Pattern)
    if ($found.Count -ne 1) {
        throw "Expected one version line in $Path, found $($found.Count)"
    }
    return $found[0].Groups[1].Value
}
function Get-CurrentVersion {
    $config = Get-FileVersion $configPath $configPattern
    $cargo = Get-FileVersion $cargoPath $cargoPattern
    if ($config -ne $cargo) {
        throw "Versions differ: $configPath has $config, $cargoPath has $cargo"
    }
    return $config
}
function Get-LatestTag {
    $latest = $null
    foreach ($tag in (Get-GitOutput @('tag', '--list', 'v*'))) {
        if ($tag -match '^v(\d+\.\d+\.\d+)$') {
            $version = [version]$Matches[1]
            if ($null -eq $latest -or $version -gt $latest) {
                $latest = $version
            }
        }
    }
    return $latest
}
function Assert-Clean {
    if (Get-GitOutput @('status', '--porcelain')) {
        throw 'The working tree has uncommitted changes. Commit or stash them first.'
    }
}
function Get-Branch {
    return [string](Get-GitOutput @('rev-parse', '--abbrev-ref', 'HEAD'))
}
function Invoke-VersionBumpCommit([string]$BumpPart) {
    $current = [version](Get-CurrentVersion)
    $latest = Get-LatestTag
    $base = if ($null -ne $latest -and $latest -gt $current) { $latest } else { $current }
    if ($base -ne $current) {
        Write-Host "Latest tag v$latest is newer than app version $current; bumping from $base."
    }
    $next = switch ($BumpPart) {
        'patch' { '{0}.{1}.{2}' -f $base.Major, $base.Minor, ($base.Build + 1) }
        'minor' { '{0}.{1}.0' -f $base.Major, ($base.Minor + 1) }
        'major' { '{0}.0.0' -f ($base.Major + 1) }
    }
    $tag = "v$next"
    if ((& git tag --list $tag) -or (Get-GitOutput @('ls-remote', '--tags', 'origin', "refs/tags/$tag"))) {
        throw "Tag $tag already exists"
    }
    Write-Host "Bumping $current -> $next"
    $config = [regex]::Replace((Read-Text $configPath), $configPattern, "  `"version`": `"$next`",")
    $cargo = [regex]::Replace((Read-Text $cargoPath), $cargoPattern, "version = `"$next`"")
    Write-Text $configPath $config
    Write-Text $cargoPath $cargo
    Invoke-Checked cargo @('update', '--workspace', '--quiet')
    Invoke-Checked git @('add', '--', $configPath, $cargoPath, 'Cargo.lock')
    Invoke-Checked git @('commit', '--quiet', '-m', "chore(release): bump version to $next")
    return $next
}
function Invoke-Release([string]$BumpPart) {
    Assert-Clean
    if ((Get-Branch) -ne 'main') {
        throw 'Run release on main, or use "bump" on a branch for a pull request.'
    }
    Invoke-Checked git @('fetch', '--quiet', '--tags', 'origin', 'main')
    & git merge-base --is-ancestor origin/main HEAD
    if ($LASTEXITCODE -ne 0) {
        throw 'Local main is behind or has diverged from origin/main. Run git pull first.'
    }
    $next = Invoke-VersionBumpCommit $BumpPart
    $tag = "v$next"
    Invoke-Checked git @('tag', $tag)
    Invoke-Checked git @('push', '--atomic', 'origin', 'main', $tag)
    Write-Host "Pushed main and $tag. The Release workflow creates a draft GitHub Release."
}
function Invoke-Bump {
    if (-not $Part) {
        throw 'Choose what to bump: pwsh ./release.ps1 bump patch|minor|major'
    }
    Assert-Clean
    if ((Get-Branch) -eq 'main') {
        throw 'Run bump on a branch for a pull request, or run "pwsh ./release.ps1 patch|minor|major" directly on main.'
    }
    Invoke-Checked git @('fetch', '--quiet', '--tags', 'origin')
    $next = Invoke-VersionBumpCommit $Part
    Write-Host "Committed v$next on $(Get-Branch). Push it, open a pull request, and after the merge run: pwsh ./release.ps1 tag"
}
function Invoke-Tag {
    Assert-Clean
    if ((Get-Branch) -ne 'main') {
        throw 'Run tag on main after the version bump is merged.'
    }
    Invoke-Checked git @('fetch', '--quiet', '--tags', 'origin', 'main')
    $head = Get-GitOutput @('rev-parse', 'HEAD')
    $remote = Get-GitOutput @('rev-parse', 'origin/main')
    if ($head -ne $remote) {
        throw 'Local main differs from origin/main. Run git pull first.'
    }
    $version = Get-CurrentVersion
    $tag = "v$version"
    if ((& git tag --list $tag) -or (Get-GitOutput @('ls-remote', '--tags', 'origin', "refs/tags/$tag"))) {
        throw "Tag $tag already exists. Bump the version first: pwsh ./release.ps1 bump patch|minor|major"
    }
    $latest = Get-LatestTag
    if ($null -ne $latest -and [version]$version -le $latest) {
        throw "Version $version is not newer than the latest tag v$latest"
    }
    Invoke-Checked git @('tag', $tag)
    Invoke-Checked git @('push', 'origin', $tag)
    Write-Host "Pushed $tag. The Release workflow creates a draft GitHub Release."
}
switch ($Command) {
    'patch' { Invoke-Release 'patch' }
    'minor' { Invoke-Release 'minor' }
    'major' { Invoke-Release 'major' }
    'bump' { Invoke-Bump }
    'tag' { Invoke-Tag }
}
