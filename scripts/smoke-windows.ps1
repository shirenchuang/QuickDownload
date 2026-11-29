[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$AppPath,

    [ValidateRange(1, 65535)]
    [int]$FixturePort = 44581,

    [ValidateRange(5, 300)]
    [int]$TimeoutSeconds = 45,

    [scriptblock]$InstallUpgrade
)

$ErrorActionPreference = 'Stop'
if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
    throw 'Run this test in an interactive Windows session.'
}

Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes

$app = Get-Item -LiteralPath $AppPath
if ($app.PSIsContainer -or $app.Name -ne 'quickdownload.exe') {
    throw 'Pass the installed quickdownload.exe to -AppPath.'
}
if (Get-Process -Name quickdownload -ErrorAction SilentlyContinue) {
    throw 'Close any running QuickDownload instance before starting the test.'
}

$fixtureUrl = "http://127.0.0.1:${FixturePort}/fixture.mp4"
Invoke-WebRequest -UseBasicParsing -Uri $fixtureUrl -Method Head -TimeoutSec 10 | Out-Null
$toolDirectory = Join-Path $app.DirectoryName 'tools'
$ffprobe = Join-Path $toolDirectory 'ffprobe.exe'
foreach ($tool in @('ffprobe.exe', 'ffmpeg.exe', 'deno.exe', 'yt-dlp-runtime\yt-dlp.exe')) {
    $toolPath = Join-Path $toolDirectory $tool
    if (!(Test-Path -LiteralPath $toolPath -PathType Leaf)) {
        throw "Installed resource is missing: $toolPath"
    }
}

$testData = Join-Path ([IO.Path]::GetTempPath()) ('quickdownload-smoke-' + [guid]::NewGuid().ToString('N'))
Write-Host "Installed build: $($app.VersionInfo.ProductVersion) ($($app.FullName))"
Write-Host "Test data: $testData"

function Start-TestApp {
    $start = [Diagnostics.ProcessStartInfo]::new($app.FullName)
    $start.WorkingDirectory = $app.DirectoryName
    $start.UseShellExecute = $false
    $start.EnvironmentVariables['QUICKDOWNLOAD_DATA_DIR'] = $testData
    [Diagnostics.Process]::Start($start)
}

function Wait-Control($process, [string]$name, $type) {
    $element = [System.Windows.Automation.AutomationElement]
    $conditions = [System.Windows.Automation.Condition[]]@(
        [System.Windows.Automation.PropertyCondition]::new($element::NameProperty, $name)
        [System.Windows.Automation.PropertyCondition]::new($element::ControlTypeProperty, $type)
        [System.Windows.Automation.PropertyCondition]::new($element::IsEnabledProperty, $true)
    )
    $condition = [System.Windows.Automation.AndCondition]::new($conditions)
    $timer = [Diagnostics.Stopwatch]::StartNew()
    while ($timer.Elapsed.TotalSeconds -lt $TimeoutSeconds) {
        $process.Refresh()
        if ($process.HasExited) {
            throw "QuickDownload exited with code $($process.ExitCode) while waiting for '$name'."
        }
        if ($process.MainWindowHandle -ne [IntPtr]::Zero) {
            try {
                $window = $element::FromHandle($process.MainWindowHandle)
                $control = $window.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $condition)
                if ($null -ne $control) {
                    return $control
                }
            } catch [System.Windows.Automation.ElementNotAvailableException] {
                # WebView2 can replace the accessibility subtree during navigation.
            }
        }
        Start-Sleep -Milliseconds 250
    }
    throw "Timed out waiting for the enabled QuickDownload control '$name'."
}

function Invoke-Button($process, [string]$name) {
    $button = Wait-Control $process $name ([System.Windows.Automation.ControlType]::Button)
    $button.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
}

function Download-TestMedia($process, [string]$url, [string]$title) {
    $link = Wait-Control $process '媒体链接' ([System.Windows.Automation.ControlType]::Edit)
    $link.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).SetValue($url)
    Invoke-Button $process '解析链接'
    Invoke-Button $process '下载视频'
    # Wait for completion in the queue before leaving it. Enqueueing can still navigate there.
    $null = Wait-Control $process "查看文件 $title" ([System.Windows.Automation.ControlType]::Button)
    Invoke-Button $process '历史记录'
    $null = Wait-Control $process '搜索历史记录' ([System.Windows.Automation.ControlType]::Edit)
    $null = Wait-Control $process "查看文件 $title" ([System.Windows.Automation.ControlType]::Button)
}

function Get-PublishedMp4s {
    $downloads = Join-Path $testData 'Downloads'
    Get-ChildItem -LiteralPath $downloads -Directory | Where-Object Name -ne '.quickdownload' |
        ForEach-Object { Get-ChildItem -LiteralPath $_.FullName -Filter '*.mp4' -File -Recurse }
}

function Assert-VideoAndAudio([string]$path) {
    $media = & $ffprobe -v error -show_entries 'stream=codec_type' -of json $path | ConvertFrom-Json
    $streams = @($media.streams.codec_type)
    if ($LASTEXITCODE -ne 0 -or $streams -notcontains 'audio' -or $streams -notcontains 'video') {
        throw 'Bundled ffprobe did not find both audio and video in the published MP4.'
    }
    Write-Host "Downloaded and verified $path"
}

$applicationProcess = $null
try {
    $applicationProcess = Start-TestApp
    Download-TestMedia $applicationProcess $fixtureUrl 'fixture'
    $files = @(Get-PublishedMp4s)
    if ($files.Count -ne 1) {
        throw "Expected one published MP4, found $($files.Count)."
    }
    $originalFile = $files[0].FullName
    Assert-VideoAndAudio $originalFile
    $originalHash = (Get-FileHash -LiteralPath $originalFile -Algorithm SHA256).Hash
    if (!$applicationProcess.CloseMainWindow() -or !$applicationProcess.WaitForExit(10000)) {
        throw 'QuickDownload did not exit when its main window was closed.'
    }
    if ($InstallUpgrade) { & $InstallUpgrade }

    $applicationProcess = Start-TestApp
    Invoke-Button $applicationProcess '历史记录'
    $null = Wait-Control $applicationProcess '查看文件 fixture' ([System.Windows.Automation.ControlType]::Button)
    if ($InstallUpgrade) {
        Write-Host 'The upgraded application shows the original download in history.'
        Invoke-Button $applicationProcess '下载队列'
        Download-TestMedia $applicationProcess "http://127.0.0.1:${FixturePort}/plan-720.mp4" 'plan-720'
        Write-Host 'The upgraded application shows the second download in history.'
        $historySearch = Wait-Control $applicationProcess '搜索历史记录' ([System.Windows.Automation.ControlType]::Edit)
        $historySearch.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern).SetValue('fixture')
        $null = Wait-Control $applicationProcess '查看文件 fixture' ([System.Windows.Automation.ControlType]::Button)
        $added = @(Get-PublishedMp4s | Where-Object FullName -ne $originalFile)
        if ($added.Count -ne 1) {
            throw "Expected one new MP4 after upgrade, found $($added.Count)."
        }
        Assert-VideoAndAudio $added[0].FullName
        if ((Get-FileHash -LiteralPath $added[0].FullName -Algorithm SHA256).Hash -eq $originalHash) {
            throw 'The second download returned the first fixture instead of a different video.'
        }
    }
    if ((Get-FileHash -LiteralPath $originalFile -Algorithm SHA256).Hash -ne $originalHash) {
        throw 'The original media file changed after reopening QuickDownload.'
    }
    if ($InstallUpgrade) {
        Write-Host "PASS: upgrade retained history and original SHA-256 $originalHash, and the new build downloaded another MP4."
    } else {
        Write-Host 'PASS: installed application launched, downloaded a local MP4, and retained history after restart.'
    }
} finally {
    if ($null -ne $applicationProcess -and !$applicationProcess.HasExited) {
        $null = $applicationProcess.CloseMainWindow()
        if (!$applicationProcess.WaitForExit(5000)) {
            $applicationProcess.Kill()
        }
    }
}
