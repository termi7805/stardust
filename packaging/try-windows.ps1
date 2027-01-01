# Usage: try-windows.ps1 dist\Stardust-<version>-windows-x64.exe
# Installs the setup program for this user, opens the app, asks the service for its list and
# uninstalls it. Only for a disposable machine: it replaces an installed Stardust.

param([Parameter(Mandatory)][string]$Setup)
$ErrorActionPreference = "Stop"
$setup = (Resolve-Path $Setup).Path
$app = "$env:LOCALAPPDATA\Programs\Stardust"
$log = Join-Path ([IO.Path]::GetTempPath()) "stardust-setup.log"
$quiet = "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"

$installed = Start-Process $setup ($quiet + "/LOG=$log") -Wait -PassThru
if ($installed.ExitCode) { Get-Content $log; throw "setup: $($installed.ExitCode)" }
foreach ($name in "stardust-app.exe", "stardust.exe", "stardustd.exe", "unins000.exe") {
    if (-not (Test-Path "$app\$name")) { throw "$name is not installed" }
}

$ErrorActionPreference = "Continue"
$told = (& "$app\stardustd.exe" sandbox-check 2>&1 | Out-String).Trim()
$code = $LASTEXITCODE
$ErrorActionPreference = "Stop"
if ($code -eq 0 -or $told -notmatch "Windows") { throw "sandbox-check: $code $told" }

$window = Start-Process "$app\stardust-app.exe" -PassThru
Start-Sleep 15
if ($window.HasExited) { throw "the app closed by itself: $($window.ExitCode)" }
& "$app\stardust.exe" list
if ($LASTEXITCODE) { throw "stardust list: $LASTEXITCODE" }
Stop-Process $window

$removed = Start-Process "$app\unins000.exe" $quiet -Wait -PassThru
if ($removed.ExitCode) { throw "uninstall: $($removed.ExitCode)" }
for ($i = 0; $i -lt 20 -and (Test-Path $app); $i++) { Start-Sleep 1 }
if (Test-Path $app) { Get-ChildItem $app; throw "the uninstaller left files behind" }
"installed, opened, answered and uninstalled"
