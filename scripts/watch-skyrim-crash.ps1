$ErrorActionPreference = 'SilentlyContinue'
$skseDir = Join-Path $env:USERPROFILE 'Documents\My Games\Skyrim Special Edition\SKSE'
$startTs = Get-Date
$seen = $false
$lastPid = $null

while ($true) {
    $p = Get-Process SkyrimSE -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($p) {
        if (-not $seen -or $p.Id -ne $lastPid) {
            $seen = $true
            $lastPid = $p.Id
            [Console]::Out.WriteLine("SKYRIM_UP pid=$($p.Id)")
            [Console]::Out.Flush()
        }
    } elseif ($seen) {
        $seen = $false
        $crashes = @(Get-ChildItem $skseDir -Filter '*crash*' -ErrorAction SilentlyContinue | Where-Object { $_.LastWriteTime -ge $startTs } | Select-Object -ExpandProperty Name)
        $ev = Get-WinEvent -FilterHashtable @{LogName='Application'; Id=1000; StartTime=$startTs} -MaxEvents 1 -ErrorAction SilentlyContinue | Where-Object { $_.Message -match 'SkyrimSE' }
        $evMsg = if ($ev) { (($ev.Message -split "`n") | Select-Object -First 4) -join ' | ' } else { 'none' }
        [Console]::Out.WriteLine("SKYRIM_EXITED pid=$lastPid crashes=[$($crashes -join ',')] win_event=[$evMsg]")
        [Console]::Out.Flush()
        $lastPid = $null
    }
    Start-Sleep -Seconds 2
}
