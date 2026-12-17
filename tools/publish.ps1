# tools/publish.ps1 - run by publish.bat / release.bat (keep ASCII-only: Windows PowerShell 5.1 misreads UTF-8 without BOM)
#
#   publish.bat                 commit + push this repo (TraderOS)
#   publish.bat release         ... and tag the next version (v0.2.1 -> v0.2.2); GitHub Actions builds the Release
#   publish.bat release 0.3.0   ... tag this exact version
#   publish.bat -m "message"    commit message
#   publish.bat release -y      release without asking (answers y) - used by ship.bat
#
# Commit message (no need to type one):
#   1) -m "..." if given
#   2) else publish.msg in the repo folder (UTF-8; first line = title, rest = details).
#      Claude writes this file when it changes files; it is deleted after a successful push.
#   3) else made from the changed paths, e.g. "update: web_ui, services/guidelines (3 files)"
# Version bump: a line "bump: minor - reason" (or "bump: major - reason") in publish.msg / -m is taken out of the
#   commit message and remembered in .git/traderos-bump.txt (not committed). The next release then raises the
#   middle number (v0.2.50 -> v0.3.0) instead of the last one, shows the reasons, and lets you pick p = patch instead.
#   Claude adds this line when a change is big enough (a new feature/screen, not fixes or tweaks).
#   The file is cleared after a release is tagged.
# Release tag message: commit titles since the previous tag (made automatically).
# Release page text: .github/workflows/release.yml writes it from the full commit messages since the previous tag.
#
# Public repo (traderko/trader-os - other users update from it; this repo's origin is the private one):
#   put a file public.now in the repo folder (content = version like 0.18.132, empty = latest tag) and then ship.now.
#   publish.ps1 then ONLY pushes that tagged version to the public repo (main = that commit + the tag, so its
#   GitHub Actions builds the public release) and stops - no commit, no new tag. Remote "public" is added if missing.
#   Claude does this only when the user asks to publish to the public repo.
#
# Safety: stops before committing if data/, secrets/, uploads/, logs/, venv/ or a .env file would be committed,
# or if a changed file looks like it contains a secret (tools/check_secrets.py).

param([Parameter(ValueFromRemainingArguments = $true)][string[]]$Rest)
$ErrorActionPreference = 'Stop'

$release = $false; $version = $null; $msg = $null; $yes = $false
for ($i = 0; $i -lt $Rest.Count; $i++) {
    $a = $Rest[$i]
    if ($a -eq 'release') { $release = $true }
    elseif ($a -eq '-y' -or $a -eq 'yes') { $yes = $true }
    elseif ($a -eq '-m' -and $i + 1 -lt $Rest.Count) { $msg = $Rest[$i + 1]; $i++ }
    elseif ($a -match '^v?\d+\.\d+\.\d+$') { $version = $a.TrimStart('v') }
    else { Write-Host "  unknown argument: $a"; exit 1 }
}

$repo = Split-Path -Parent $PSScriptRoot
$msgFile = $null
if (-not $msg) {
    $f = Join-Path $repo 'publish.msg'
    if (Test-Path $f) {
        $t = (Get-Content -Raw -Encoding UTF8 $f)
        if ($t -and $t.Trim()) { $msg = $t.Trim(); $msgFile = $f }
    }
}
# "bump: minor|major - reason" lines -> remembered for the next release, not part of the commit message
$bumpNew = @()
if ($msg) {
    $keep = @()
    foreach ($line in ($msg -split "\r?\n")) {
        if ($line -match '^\s*bump\s*:\s*(minor|major)\b[\s:-]*(.*)$') { $bumpNew += ($Matches[1].ToLower() + "`t" + $Matches[2].Trim()) }
        else { $keep += $line }
    }
    $msg = ($keep -join "`n").Trim()
    if (-not $msg) { $msg = $null }
}
$bumpFile = Join-Path $repo '.git\traderos-bump.txt'
$utf8 = New-Object System.Text.UTF8Encoding $false
$tmpDir = if ($env:TEMP) { $env:TEMP } else { [IO.Path]::GetTempPath() }
$tmpMsg = Join-Path $tmpDir 'traderos-publish-msg.txt'

# the real git program (calling plain "git" inside a function named Git would call the function itself)
$gitExe = (Get-Command git -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1).Source
if (-not $gitExe) { Write-Host "  git not found - install Git for Windows"; exit 1 }

function Step($t) { Write-Host ""; Write-Host "== $t" -ForegroundColor Cyan }
function Git {
    # git writes progress/warnings (e.g. "LF will be replaced by CRLF") to stderr - only the exit code means failure
    $ErrorActionPreference = 'Continue'
    $out = & $gitExe -C $repo @args 2>&1 | ForEach-Object { "$_" }
    if ($LASTEXITCODE -ne 0) { $out | ForEach-Object { Write-Host "   $_" }; throw "git $($args -join ' ') failed" }
    return $out | Where-Object { $_ -notmatch '^warning: ' }
}
function FindPython {
    # full path of the program (a bare name could resolve to a PowerShell function of the same name)
    $venv = Join-Path $repo 'venv\Scripts\python.exe'
    if (Test-Path $venv) { return @($venv) }
    foreach ($n in @('py', 'python', 'python3')) {
        $c = Get-Command $n -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($c) { if ($n -eq 'py') { return @($c.Source, '-3') } else { return @($c.Source) } }
    }
    throw "Python not found (needed for the secret check)"
}
function AutoMessage($files) {
    $parts = @($files | ForEach-Object {
        $f = $_ -replace '\\', '/'
        if ($f -match '^(web_ui|admin_ui|mt5_ea|alembic|tools|util|\.github)/') { $Matches[1] }
        elseif ($f -match '^(services|api|db|schemas|mt5)/(.+)$') { "$($Matches[1])/$([IO.Path]::GetFileNameWithoutExtension($Matches[2]))" }
        else { $f }
    } | Select-Object -Unique)
    $list = if ($parts.Count -gt 6) { ($parts[0..5] -join ', ') + ', ...' } else { $parts -join ', ' }
    return "update: $list ($(@($files).Count) files)"
}

try {
    $publicFlag = Join-Path $repo 'public.now'
    if (Test-Path $publicFlag) {
        Step "public repo : push a released version"
        $want = ''
        try { $want = ((Get-Content -Raw -Encoding UTF8 $publicFlag) + '').Trim() } catch { }
        Remove-Item $publicFlag -ErrorAction SilentlyContinue
        $pubUrl = 'https://github.com/traderko/trader-os.git'
        if (-not (@(Git remote) -contains 'public')) { Git remote add public $pubUrl | Out-Null; Write-Host "   remote 'public' added" }
        Git fetch -q --tags origin | Out-Null
        if (-not $want) {
            $tv = @(Git tag --list 'v*' | ForEach-Object { $v = $_.ToString().TrimStart('v'); try { [version]$v } catch { $null } } | Where-Object { $_ } | Sort-Object)
            if (-not $tv.Count) { throw "no version tag to publish" }
            $want = $tv[-1].ToString()
        }
        $ptag = 'v' + $want.TrimStart('v')
        if (-not (Git tag --list $ptag)) { throw "tag $ptag not found" }
        Write-Host "   pushing $ptag to public main ..."
        Git push -q public "$($ptag)^{commit}:refs/heads/main" | Out-Null
        Git push -q public "refs/tags/$($ptag)" | Out-Null
        Write-Host "   public repo now at $ptag - its GitHub Actions builds the release (1-2 min)" -ForegroundColor Green
        Write-Host "   https://github.com/traderko/trader-os/releases"
        exit 0
    }

    Step "TraderOS : commit + push"
    # guide: rebuild docs/guide/commands.md and warn about bot commands without a guide page (tools/guide_check.py)
    try {
        $gp = @(FindPython)
        $gArgs = @($gp | Select-Object -Skip 1) + @((Join-Path (Join-Path $repo 'tools') 'guide_check.py'))
        & $gp[0] @gArgs
    } catch { Write-Host "   guide check skipped: $_" -ForegroundColor Yellow }
    Git add -A | Out-Null
    $staged = @(Git diff --cached --name-only --diff-filter=ACMR)
    $all = @(Git diff --cached --name-only)
    $bad = $all | Where-Object {
        ($_ -match '^(data|secrets|uploads|logs|venv|\.venv)/') -or (($_ -match '(^|/)\.env') -and ($_ -notmatch '\.env\.example$'))
    }
    if ($bad) {
        Git reset -q | Out-Null
        Write-Host "   STOP - these must not be committed:" -ForegroundColor Red
        $bad | ForEach-Object { Write-Host "     $_" -ForegroundColor Red }
        Write-Host "   Add them to .gitignore (if already tracked: git rm --cached <file>) and run again."
        exit 2
    }
    if ($staged.Count) {
        $py = @(FindPython)
        $paths = $staged | ForEach-Object { Join-Path $repo $_ }
        $pyExe = $py[0]
        $pyArgs = @($py | Select-Object -Skip 1) + @((Join-Path (Join-Path $repo 'tools') 'check_secrets.py')) + @($paths)
        & $pyExe @pyArgs
        if ($LASTEXITCODE -ne 0) { Git reset -q | Out-Null; exit 2 }
    }
    if (-not $all.Count) { Write-Host "   nothing to commit" }
    else {
        $m = if ($msg) { $msg } else { AutoMessage $all }
        Write-Host "   $($all.Count) file(s) - $(($m -split "`n")[0])"
        [IO.File]::WriteAllText($tmpMsg, $m + "`n", $utf8)     # file + UTF-8: Korean text stays intact
        Git commit -q -F $tmpMsg | Out-Null
    }
    # another PC may have pushed first - put this commit on top of it (same changes on both sides merge cleanly)
    try { Git pull --rebase -q | Out-Null }
    catch {
        try { Git rebase --abort | Out-Null } catch { }
        Write-Host "   STOP - could not combine with what was pushed from elsewhere. Run: git pull --rebase (fix conflicts), then publish again." -ForegroundColor Red
        exit 2
    }
    Git push -q | Out-Null
    Write-Host "   pushed" -ForegroundColor Green
    if ($msgFile) { Remove-Item $msgFile -ErrorAction SilentlyContinue }   # used - next changes start a new one
    if ($bumpNew.Count) {
        $old = if (Test-Path $bumpFile) { [IO.File]::ReadAllText($bumpFile, $utf8) } else { '' }
        [IO.File]::WriteAllText($bumpFile, $old + (($bumpNew -join "`n") + "`n"), $utf8)
        Write-Host "   next release will raise the middle number (bump: $(($bumpNew | ForEach-Object { ($_ -split "`t")[0] } | Select-Object -Unique) -join ', '))" -ForegroundColor Yellow
    }

    if ($release) {
        Step "release"
        Git fetch -q --tags | Out-Null
        $tags = @(Git tag --list 'v*' | ForEach-Object {
            $v = $_.ToString().TrimStart('v'); try { [version]$v } catch { $null } } | Where-Object { $_ } | Sort-Object)
        $last = if ($tags.Count) { $tags[-1] } else { $null }
        # pending bumps written by earlier publishes (see "Version bump" above)
        $pending = @()
        if (Test-Path $bumpFile) { $pending = @([IO.File]::ReadAllLines($bumpFile, $utf8) | Where-Object { $_.Trim() }) }
        $level = 'patch'
        foreach ($p in $pending) {
            $lv = ($p -split "`t")[0]
            if ($lv -eq 'major') { $level = 'major' } elseif ($lv -eq 'minor' -and $level -ne 'major') { $level = 'minor' }
        }
        $patchVer = if ($last) { "{0}.{1}.{2}" -f $last.Major, $last.Minor, ([Math]::Max($last.Build, 0) + 1) } else { '0.1.0' }
        $auto = -not $version
        if ($auto) {
            $version = $patchVer
            if ($last -and $level -eq 'major') { $version = "{0}.0.0" -f ($last.Major + 1) }
            if ($last -and $level -eq 'minor') { $version = "{0}.{1}.0" -f $last.Major, ($last.Minor + 1) }
        }
        $tag = "v$version"
        if ($last) { Write-Host "   latest: v$last" }
        $choice = '(y/N)'
        if ($auto -and $last -and $level -ne 'patch') {
            Write-Host "   $level version up - reasons:" -ForegroundColor Yellow
            $pending | ForEach-Object { $r = ($_ -split "`t", 2)[1]; Write-Host "     - $(if ($r) { $r } else { '(no reason)' })" }
            $choice = "(y = $tag / p = v$patchVer instead / N)"
        }
        if ($yes) { $ans = 'y'; Write-Host "   Create release $tag (auto)" }
        else { $ans = Read-Host "   Create release $tag ? $choice" }
        if ($auto -and $ans -match '^[pP]') { $version = $patchVer; $tag = "v$version" }
        elseif ($ans -notmatch '^[yY]') { Write-Host "   skipped"; exit 0 }
        if (Git tag --list $tag) { throw "tag $tag already exists - give a version: release.bat 0.3.0" }
        $range = if ($last) { "v$last..HEAD" } else { 'HEAD' }
        $log = Git log --format='- %s' -n 50 $range
        $notes = "TraderOS $tag`n`n" + (($log | ForEach-Object { "$_" }) -join "`n")
        [IO.File]::WriteAllText($tmpMsg, $notes + "`n", $utf8)
        Git tag -a $tag -F $tmpMsg | Out-Null
        Git push -q origin $tag | Out-Null
        Remove-Item $bumpFile -ErrorAction SilentlyContinue    # used by this release
        $url = (Git remote get-url origin | Select-Object -First 1).ToString() -replace '\.git$', '' -replace '^git@github\.com:', 'https://github.com/'
        Write-Host "   tagged $tag - GitHub is building the release (1-2 min):" -ForegroundColor Green
        Write-Host "   $url/releases"
    }
    Write-Host ""
    Write-Host "Done." -ForegroundColor Green
} catch {
    Write-Host ""
    Write-Host "FAILED: $($_.Exception.Message)" -ForegroundColor Red
    exit 1
}
