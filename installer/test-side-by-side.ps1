# Installs Setup beside a stand-in for another worktree-dev and checks that nothing of the other one
# changes, on install or uninstall. It writes to the user profile: for a throwaway machine (ci.yml).
# With -Next, a newer Setup, it also updates to that one the way Settings does.
param([Parameter(Mandatory)][string]$Setup, [string]$Next, [string]$NextVersion)
$ErrorActionPreference = 'Stop'
if (-not $env:CI) { throw 'this overwrites files in your user profile; it only runs in CI' }

$work = Join-Path $env:RUNNER_TEMP 'side-by-side'
$stubs = Join-Path $work 'stubs'
New-Item -ItemType Directory -Force $stubs, "$HOME\.claude", "$HOME\.local\bin", "$HOME\.config\wtd" | Out-Null

# present, so Setup doesn't install them; `code` records what it's asked to do
$codeLog = Join-Path $work 'code.log'
"@echo %*>>`"$codeLog`"" | Set-Content "$stubs\code.cmd"
'@exit /b 0' | Set-Content "$stubs\claude.cmd"
$env:PATH = "$stubs;$env:PATH"

'{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"/c/other/.wtd/hooks/wt-status.sh stop"}]}]}}' | Set-Content "$HOME\.claude\settings.json"
'other install' | Set-Content "$HOME\.local\bin\agent"
'C:\other' | Set-Content "$HOME\.config\wtd\dev-root"

$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
function State {
    $files = Get-ChildItem "$HOME\.claude", "$HOME\.local\bin", "$HOME\.config\wtd" -Recurse -File -Force |
        ForEach-Object { "$($_.FullName) $((Get-FileHash $_.FullName).Hash)" }
    $extra = foreach ($f in "$HOME\.bashrc", "$HOME\.bash_profile", "$HOME\.claude.json", "$env:APPDATA\Code\User\settings.json") { "$f $(Test-Path $f)" }
    $logon = "logon: $((Get-ItemProperty $run -ErrorAction SilentlyContinue).PSObject.Properties.Name -like 'WorkTreeDev*')"
    (@($files) + $extra + $logon) -join "`n"
}
function Check($ok, $what) {
    if (-not $ok) { throw "FAILED: $what" }
    Write-Host "ok: $what"
}
function Run($exe, [string[]]$arguments) {
    $p = Start-Process $exe -ArgumentList $arguments -PassThru
    if (-not $p.WaitForExit(180000)) { throw "$exe still running after 3 minutes" }
    Check ($p.ExitCode -eq 0) "$(Split-Path $exe -Leaf) exits 0 (got $($p.ExitCode))"
}

$prog = Join-Path $work 'prog'
$dev = "$HOME\dev\worktree-dev-next"
$before = State

Run $Setup '/MODE=side', '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/DIR=$prog", "/LOG=$work\setup-inno.log"
Get-Content "$prog\setup.log"
Check ((State) -eq $before) 'installing leaves the other install alone'
Check (Test-Path "$dev\.wtd\isolated") 'it has its own dev root'
Check (-not (Test-Path "$prog\current")) 'no main install was made'
Check ((Get-Content $codeLog -Raw) -match 'worktree-dev-next\.vsix') 'its own extension was installed'

$wtd = "$dev\.wtd\bin\wtd.exe"
$version = (& $wtd version | Out-String | ConvertFrom-Json)
Check ($version.dev_root -eq $dev) 'its wtd works on its own dev root'
Run $wtd 'daemon', 'start'
& $wtd daemon status | Out-Host
Check ($LASTEXITCODE -eq 0) 'its daemon runs'
Check ([IO.Directory]::GetFiles('\\.\pipe\') -contains '\\.\pipe\wtd-next') 'on its own pipe'
Check ((State) -eq $before) 'running it leaves the other install alone'

if ($Next) {
    $sha = (Get-FileHash $Next -Algorithm SHA256).Hash.ToLower()
    $url = ([Uri]$Next).AbsoluteUri
    $manifest = @{ version = $NextVersion; payload = @{ url = $url; sha256 = $sha }; setup = @{ url = $url; sha256 = $sha } } | ConvertTo-Json
    [IO.File]::WriteAllText("$work\latest.json", $manifest)
    $env:WTD_UPDATE_URL = ([Uri]"$work\latest.json").AbsoluteUri
    $env:WTD_PROGRAM_DIR = $prog
    $was = (& $wtd daemon status | Out-String)
    & $wtd update setup | Tee-Object -Variable said | Out-Host
    Check ($LASTEXITCODE -eq 0) 'it updates itself without a window'
    Check (($said | Select-Object -Last 1 | ConvertFrom-Json).updated -eq $NextVersion) 'and says to what'
    Check ((& $wtd version | Out-String | ConvertFrom-Json).version -eq $NextVersion) 'the new version is in place'
    $now = (& $wtd daemon status | Out-String)
    Check ($LASTEXITCODE -eq 0 -and $now -ne $was) 'its daemon was restarted'
    Write-Host "$was -> $now"
    Check ((State) -eq $before) 'updating leaves the other install alone'
    Remove-Item Env:\WTD_UPDATE_URL, Env:\WTD_PROGRAM_DIR
}

# the uninstaller copies itself to TEMP and returns early, so wait for its result
Start-Process "$prog\unins000.exe" -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART'
for ($i = 0; $i -lt 60 -and (Test-Path "$prog\unins000.exe"); $i++) { Start-Sleep 1 }
Check (-not (Test-Path "$prog\unins000.exe")) 'it uninstalls'
Check (-not (Test-Path $wtd)) 'its program files are gone'
Check (Test-Path "$dev\repos") 'its data is kept'
Check ((Get-Content $codeLog -Raw) -match '--uninstall-extension local\.claude-status-next') 'only its own extension was removed'
Check ((Get-Content $codeLog -Raw) -notmatch '--uninstall-extension local\.claude-status\s') "the other install's extension stays"
Check ((State) -eq $before) 'uninstalling leaves the other install alone'
