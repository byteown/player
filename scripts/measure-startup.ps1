# PowerShell 7.4+ on Windows, from the workspace root.
param([ValidateSet("debug","release")][string]$ProfileName = "release")
$ErrorActionPreference = "Stop"
$executable = (Resolve-Path "target/$ProfileName/player-gui.exe").Path
$folder = [IO.Directory]::CreateTempSubdirectory("player-launch-").FullName
$fixture = @{
    PLAYER_GUI_SERVER_URL = "http://127.0.0.1:1"
    PLAYER_GUI_GUEST_DB = Join-Path $folder "guest.sqlite3"
    PLAYER_GUI_ACCOUNT_DB = Join-Path $folder "account.sqlite3"
    PLAYER_GUI_SESSION_NAMESPACE = [guid]::NewGuid().ToString()
    WEBVIEW2_USER_DATA_FOLDER = Join-Path $folder "profile"
}
foreach ($iteration in 0..5) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $app = Start-Process -FilePath $executable -PassThru -Environment $fixture -NoNewWindow
    try {
        while ($app.MainWindowHandle -eq 0) {
            if ($app.HasExited -or $timer.ElapsedMilliseconds -gt 15000) { throw "No Player window" }
            [Threading.Thread]::Sleep(3)
            $app.Refresh()
        }
        $elapsed = $timer.ElapsedMilliseconds
        Start-Sleep -Milliseconds 2500
        $tree = @($app.Id)
        $processes = Get-CimInstance Win32_Process -Property ProcessId,ParentProcessId
        for ($i=0; $i -lt $tree.Count; $i++) {
            $parent = $tree[$i]
            $tree += @($processes | Where-Object ParentProcessId -eq $parent | Select-Object -ExpandProperty ProcessId)
        }
        $rows = Get-Process -Id $tree -ErrorAction SilentlyContinue
        [PSCustomObject]@{
            Run = $iteration
            WindowMs = $elapsed
            PrivateMiB = [math]::Round(($rows.PrivateMemorySize64 | Measure-Object -Sum).Sum / 1MB,1)
            Processes = $rows.Count
        } | ConvertTo-Json -Compress
    } finally {
        $app.Refresh()
        if (!$app.HasExited) {
            if (!$app.CloseMainWindow()) { throw "Window close request failed" }
            if (!$app.WaitForExit(10000)) {
                Stop-Process -InputObject $app
                throw "Player did not exit after closing its window"
            }
        }
        $app.Dispose()
    }
    Start-Sleep -Milliseconds 600
}
