# Builds dist\Stardust-<version>-windows-x64-preview-unsigned.exe. Needs Visual Studio, the Windows SDK, Python and Inno Setup 6.
$ErrorActionPreference = "Stop"
$PSNativeCommandUseErrorActionPreference = $true
$root = Split-Path $PSScriptRoot
$dist = if ($env:DIST) { $env:DIST } else { "$root\dist" }
$cargo = if ($env:CARGO) { $env:CARGO } else { "cargo" }
$target = "x86_64-pc-windows-msvc"
$text = Get-Content -Raw "$root\Cargo.toml"
$version = [regex]::Match($text, '(?s)\[workspace\.package\].*?version = "([^"]+)"').Groups[1].Value
$home_ = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { "$env:USERPROFILE\.cargo" }

$env:CARGO_ENCODED_RUSTFLAGS = @(
    "-Ctarget-feature=+crt-static"
    "--remap-path-prefix=$home_=/cargo"
    "--remap-path-prefix=$root=/stardust"
) -join [char]0x1f
if (-not (Test-Path "$root\LICENSE")) { throw "LICENSE is missing" }
New-Item -ItemType Directory -Force $dist | Out-Null
$licenses = "$dist\THIRD_PARTY_LICENSES-windows-x64.txt"
& python "$root\packaging\licenses.py" $target $licenses
if ($LASTEXITCODE) { throw "licenses.py: $LASTEXITCODE" }
Push-Location $root
try {
    & $cargo build --locked --release --target $target -p stardust-app -p stardustd
    if ($LASTEXITCODE) { throw "cargo: $LASTEXITCODE" }
} finally {
    Pop-Location
}
$built = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "$root\target" }
$built = "$built\$target\release"
$inno = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
& $inno "/DVersion=$version" "/DRoot=$root" "/DBuilt=$built" "/DDist=$dist" "/DLicenses=$licenses" "$root\packaging\windows\stardust.iss"
if ($LASTEXITCODE) { throw "Inno Setup: $LASTEXITCODE" }
Get-FileHash "$dist\Stardust-$version-windows-x64-preview-unsigned.exe"
