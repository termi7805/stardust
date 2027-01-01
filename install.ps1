# Installs or updates Stardust on Windows, only for you and without administrator permissions:
#
#   irm https://raw.githubusercontent.com/termi7805/stardust/main/install.ps1 | iex
#
# It downloads the setup program from the releases of GitHub, checks its SHA-256 and runs it.
# $env:STARDUST_VERSION chooses a version, such as 0.1.0-rc.1. Without it, the latest one or, if
# there is none yet, the newest test version.

& {
    $ErrorActionPreference = "Stop"
    $ProgressPreference = "SilentlyContinue"
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor 3072
    $repo = "termi7805/stardust"
    $web = "https://github.com/$repo/releases"

    if (-not [Environment]::Is64BitOperatingSystem) { throw "Stardust needs a 64-bit Windows." }
    if ($env:STARDUST_VERSION) {
        $tag = "v" + $env:STARDUST_VERSION.TrimStart("v")
    } else {
        $place = (Invoke-WebRequest "$web/latest" -UseBasicParsing).BaseResponse
        $place = if ($place.ResponseUri) { $place.ResponseUri } else { $place.RequestMessage.RequestUri }
        $tag = if ($place.AbsolutePath -match "/tag/(v.+)$") { $Matches[1] }
        if (-not $tag) {
            $feed = (New-Object Net.WebClient).DownloadString("$web.atom")
            # The list also has tags without files.
            foreach ($found in [regex]::Matches($feed, '/releases/tag/(v[^"]+)"')) {
                $name = $found.Groups[1].Value
                try {
                    Invoke-WebRequest "$web/download/$name/SHA256SUMS" -Method Head -UseBasicParsing | Out-Null
                    $tag = $name
                    break
                } catch { }
            }
        }
    }
    if ($tag -notmatch '^v\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?$') { throw "No version was found." }

    $from = "$web/download/$tag"
    $work = Join-Path ([IO.Path]::GetTempPath()) ("stardust-" + [Guid]::NewGuid())
    New-Item -ItemType Directory $work | Out-Null
    try {
        Invoke-WebRequest "$from/SHA256SUMS" -OutFile "$work\sums" -UseBasicParsing
        $line = Get-Content "$work\sums" | Where-Object { $_ -match '^[0-9a-f]{64}  [A-Za-z0-9._-]+-windows-x64\.exe$' }
        if (@($line).Count -ne 1) { throw "Version $tag has no file for Windows." }
        $sum, $file = $line -split "  "
        Write-Host "Downloading Stardust $tag ($file)"
        Invoke-WebRequest "$from/$file" -OutFile "$work\$file" -UseBasicParsing
        if ((Get-FileHash "$work\$file" -Algorithm SHA256).Hash -ne $sum) {
            throw "The SHA-256 of $file does not match. Nothing was installed."
        }
        $setup = Start-Process "$work\$file" "/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART" -Wait -PassThru
        if ($setup.ExitCode) { throw "The setup program failed ($($setup.ExitCode))." }
        Write-Host "Stardust is installed. Open it from the Start menu."
    } finally {
        Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
    }
}
