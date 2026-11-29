[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$InstallerPath,

    [ValidateRange(1024, 65535)]
    [int]$FixturePort = 44581,

    [string]$PreviousInstallerPath
)

$ErrorActionPreference = 'Stop'

function Read-TestPackage([string]$path) {
    $file = Get-Item -LiteralPath $path
    if ($file.PSIsContainer -or $file.Name -notmatch '^QuickDownload_([0-9]+\.[0-9]+\.[0-9]+)_x64-setup\.exe$') {
        throw 'Pass a QuickDownload Windows x64 setup executable.'
    }
    [PSCustomObject]@{ File = $file; Version = [version]$Matches[1] }
}

function Install-TestPackage($package, [string]$directory) {
    $hash = (Get-FileHash -LiteralPath $package.File.FullName -Algorithm SHA256).Hash
    Write-Host "Installing $($package.File.Name), SHA-256 $hash"
    $setup = Start-Process -FilePath $package.File.FullName -ArgumentList '/S', "/D=$directory" -Wait -PassThru
    if ($setup.ExitCode -ne 0) {
        throw "QuickDownload setup returned $($setup.ExitCode)."
    }
    $installed = Join-Path $directory 'quickdownload.exe'
    if (!(Test-Path -LiteralPath $installed -PathType Leaf)) {
        throw 'QuickDownload setup did not create the application.'
    }
    if ((Get-Item -LiteralPath $installed).VersionInfo.ProductVersion -ne $package.Version.ToString()) {
        throw "The installed application version does not match the $($package.Version) installer."
    }
}

$installer = Read-TestPackage $InstallerPath
$previousInstaller = if ($PreviousInstallerPath) { Read-TestPackage $PreviousInstallerPath }
if ($previousInstaller -and $previousInstaller.Version -ge $installer.Version) {
    throw 'The baseline installer must be older than the installer being tested.'
}
$directory = Join-Path ([IO.Path]::GetTempPath()) ('quickdownload-install-' + [guid]::NewGuid().ToString('N'))
$initialPackage = if ($previousInstaller) { $previousInstaller } else { $installer }
Install-TestPackage $initialPackage $directory
$app = Join-Path $directory 'quickdownload.exe'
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
    $smoke = @{ AppPath = $app; FixturePort = $FixturePort; TimeoutSeconds = 75 }
    if ($previousInstaller) {
        $install = (Get-Command Install-TestPackage -CommandType Function).ScriptBlock
        $smoke.InstallUpgrade = { & $install $installer $directory }.GetNewClosure()
    }
    & (Join-Path $PSScriptRoot 'smoke-windows.ps1') @smoke
} finally {
    if ($null -ne $server -and !$server.HasExited) { Stop-Process -Id $server.Id }
    if (Test-Path -LiteralPath $stdout -PathType Leaf) { Get-Content -LiteralPath $stdout -Tail 15 }
    if (Test-Path -LiteralPath $stderr -PathType Leaf) { Get-Content -LiteralPath $stderr -Tail 15 }
}
