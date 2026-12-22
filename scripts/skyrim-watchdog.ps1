$seen = $false
$crashFile = "C:\Users\madwh\Documents\My Games\Skyrim Special Edition\SKSE\SkyrimAIVoiceMod_crash.txt"
Remove-Item $crashFile -ErrorAction SilentlyContinue
while ($true) {
    $p = Get-Process -Name SkyrimSE -ErrorAction SilentlyContinue
    if ($p) {
        if (-not $seen) {
            $seen = $true
            Write-Output ("SKYRIM_STARTED pid=" + $p[0].Id)
            [Console]::Out.Flush()
        }
    } elseif ($seen) {
        Write-Output ("SKYRIM_EXITED ts=" + (Get-Date -Format "HH:mm:ss"))
        if (Test-Path $crashFile) {
            Write-Output "=== CRASH_DIAG ==="
            Get-Content $crashFile -ErrorAction SilentlyContinue
        }
        $log = "C:\Users\madwh\Documents\My Games\Skyrim Special Edition\SKSE\SkyrimAIVoiceMod_debug.txt"
        if (Test-Path $log) {
            Write-Output "=== DEBUG_TAIL ==="
            Get-Content $log -Tail 8 -ErrorAction SilentlyContinue
        }
        [Console]::Out.Flush()
        break
    }
    Start-Sleep -Milliseconds 1000
}
