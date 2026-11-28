[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$InstallerPath,

    [ValidateRange(1024, 65535)]
    [int]$FixturePort = 44581
)

$ErrorActionPreference = 'Stop'
$installer = Get-Item -LiteralPath $InstallerPath
if ($installer.PSIsContainer -or $installer.Name -notmatch '^QuickDownload_([0-9]+\.[0-9]+\.[0-9]+)_x64-setup\.exe$') {
    throw 'Pass a QuickDownload Windows x64 setup executable.'
}
$version = $Matches[1]
$hash = (Get-FileHash -LiteralPath $installer.FullName -Algorithm SHA256).Hash
Write-Host "Testing $($installer.Name), SHA-256 $hash"
$directory = Join-Path ([IO.Path]::GetTempPath()) ('quickdownload-install-' + [guid]::NewGuid().ToString('N'))
$setup = Start-Process -FilePath $installer.FullName -ArgumentList '/S', "/D=$directory" -Wait -PassThru
if ($setup.ExitCode -ne 0) {
    throw "QuickDownload setup returned $($setup.ExitCode)."
}
$app = Join-Path $directory 'quickdownload.exe'
if (!(Test-Path -LiteralPath $app -PathType Leaf)) {
    throw 'QuickDownload setup did not create the application.'
}
if ((Get-Item -LiteralPath $app).VersionInfo.ProductVersion -ne $version) {
    throw "The installed application version does not match the $version installer."
}
$stdout = Join-Path $directory 'fixture.log'
$stderr = Join-Path $directory 'fixture-error.log'
$python = Get-Command python.exe -ErrorAction Stop
$repo = Split-Path $PSScriptRoot -Parent
$server = $null
try {
    $env:PATH = "$(Join-Path $directory 'tools');$env:PATH"
    $server = Start-Process -FilePath $python.Source -ArgumentList 'tests/media_fixture.py', '--port', "$FixturePort" `
        -WorkingDirectory $repo -RedirectStandardOutput $stdout -RedirectStandardError $stderr -PassThru
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $ready = $false
    while ($timer.Elapsed.TotalSeconds -lt 45) {
        if ($server.HasExited) { throw "The media fixture exited with code $($server.ExitCode)." }
        try {
            Invoke-WebRequest -UseBasicParsing -Uri "http://127.0.0.1:${FixturePort}/fixture.mp4" -Method Head -TimeoutSec 2 | Out-Null
            $ready = $true
            break
        } catch {
            Start-Sleep -Milliseconds 250
        }
    }
    if (!$ready) { throw 'Timed out starting the local media fixture.' }
    & (Join-Path $PSScriptRoot 'smoke-windows.ps1') -AppPath $app -FixturePort $FixturePort -TimeoutSeconds 75
} finally {
    if ($null -ne $server -and !$server.HasExited) { Stop-Process -Id $server.Id }
    if (Test-Path -LiteralPath $stdout -PathType Leaf) { Get-Content -LiteralPath $stdout -Tail 15 }
    if (Test-Path -LiteralPath $stderr -PathType Leaf) { Get-Content -LiteralPath $stderr -Tail 15 }
}
