# Single canonical stack launcher/verifier for Skyrim AI Voice Mod.
# Always use this script (or skyrim-ai-launcher.exe) instead of ad-hoc process starts.
param(
    [switch]$OpenLauncherGui,
    [switch]$KeepOmniVoice,
    [string]$DebugCallbackUrl = ""
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location $RepoRoot

Write-Host "[stack] Stopping any stale sidecar processes..." -ForegroundColor Cyan
Stop-Process -Name sidecar -Force -ErrorAction SilentlyContinue
if (-not $KeepOmniVoice) {
    Write-Host "[stack] Stopping any stale OmniVoice processes..." -ForegroundColor Cyan
    Get-CimInstance Win32_Process -Filter "Name = 'python.exe' AND CommandLine LIKE '%omnivoice_server%'" -ErrorAction SilentlyContinue |
        ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
}
Start-Sleep -Milliseconds 600

# Stage latest Release binaries into installer payload & Skyrim game directory (when SkyrimSE is closed)
$sidecarSrc = Join-Path $RepoRoot "core\target\release\sidecar.exe"
$sidecarStage = Join-Path $RepoRoot "dist\SkyrimAIVoiceMod-Installer\payload\sidecar.exe"
if ((Test-Path $sidecarSrc) -and (Test-Path (Split-Path $sidecarStage))) {
    Copy-Item -Force $sidecarSrc $sidecarStage
    Write-Host "[stack] Staged sidecar.exe -> payload" -ForegroundColor Green
}

$dllSrc = Join-Path $RepoRoot "plugin\build\Release\SkyrimAIVoiceMod.dll"
$dllStage = Join-Path $RepoRoot "dist\SkyrimAIVoiceMod-Installer\payload\Data\SKSE\Plugins\SkyrimAIVoiceMod.dll"
$dllGame = "C:\Program Files (x86)\Steam\steamapps\common\Skyrim Special Edition\Data\SKSE\Plugins\SkyrimAIVoiceMod.dll"
if (Test-Path $dllSrc) {
    if (Test-Path (Split-Path $dllStage)) { Copy-Item -Force $dllSrc $dllStage }
    $sky = Get-Process -Name SkyrimSE -ErrorAction SilentlyContinue
    if (-not $sky -and (Test-Path (Split-Path $dllGame))) {
        Copy-Item -Force $dllSrc $dllGame
        Write-Host "[stack] Deployed SkyrimAIVoiceMod.dll -> Skyrim SE" -ForegroundColor Green
    } elseif ($sky) {
        Write-Host "[stack] WARN: SkyrimSE.exe is running; skipped DLL overwrite" -ForegroundColor Yellow
    }
}

# Read launcher_config.json (single source of truth)
$cfgPath = Join-Path $RepoRoot "data\launcher_config.json"
$cfg = Get-Content $cfgPath -Raw | ConvertFrom-Json
$omniUrl = if ($cfg.omnivoice_server_url) { $cfg.omnivoice_server_url.TrimEnd('/') } else { "http://127.0.0.1:8789" }
$omniPort = ([Uri]$omniUrl).Port

if ($OpenLauncherGui) {
    $launcherExe = Join-Path $RepoRoot "core\target\release\skyrim-ai-launcher.exe"
    if (Test-Path $launcherExe) {
        Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{
            CommandLine = "`"$launcherExe`""
            CurrentDirectory = $RepoRoot
        } | Out-Null
        Write-Host "[stack] Launched skyrim-ai-launcher.exe" -ForegroundColor Green
        exit 0
    }
}

# Hidden startup info so background sidecar/OmniVoice never pop up blank cmd.exe windows
$hiddenStartup = New-CimInstance -ClassName Win32_ProcessStartup -Property @{ ShowWindow = [uint16]0 } -ClientOnly

# Start OmniVoice if selected in launcher_config.json
if ($cfg.voice_engine -eq "local_omni_voice") {
    $alreadyReady = $false
    if ($KeepOmniVoice) {
        try {
            $h = Invoke-RestMethod -Uri "$omniUrl/health" -TimeoutSec 2
            if ($h.ready -eq $true) {
                Write-Host "[stack] OmniVoice already READY: device=$($h.device) gpu=$($h.gpu) profiles=$($h.profiles_loaded)" -ForegroundColor Green
                $alreadyReady = $true
            }
        } catch {}
    }
    if (-not $alreadyReady) {
        $omniPy = (Resolve-Path (Join-Path $RepoRoot "tools\omnivoice_server\.venv\Scripts\python.exe")).Path
        $omniScript = (Resolve-Path (Join-Path $RepoRoot "tools\omnivoice_server\server.py")).Path
        $res = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{
            CommandLine = "`"$omniPy`" `"$omniScript`" --host 127.0.0.1 --port $omniPort"
            CurrentDirectory = $RepoRoot
            ProcessStartupInformation = $hiddenStartup
        }
        Write-Host "[stack] Started OmniVoice PID=$($res.ProcessId) on port $omniPort; waiting for /health..." -ForegroundColor Cyan
        $ready = $false
        for ($i = 0; $i -lt 60; $i++) {
            Start-Sleep -Seconds 1
            try {
                $h = Invoke-RestMethod -Uri "$omniUrl/health" -TimeoutSec 2
                if ($h.ready -eq $true) {
                    Write-Host "[stack] OmniVoice READY: device=$($h.device) gpu=$($h.gpu) profiles=$($h.profiles_loaded)" -ForegroundColor Green
                    $ready = $true
                    break
                }
            } catch {}
        }
        if (-not $ready) {
            Write-Error "[stack] FAIL: OmniVoice did not become ready on $omniUrl/health within 60s!"
            exit 1
        }
    }
}

# Start sidecar.exe (which auto-loads data/launcher_config.json)
$sidecarLogDir = Join-Path $RepoRoot "data\logs"
New-Item -ItemType Directory -Force -Path $sidecarLogDir | Out-Null
$sidecarLog = Join-Path $sidecarLogDir "sidecar_runtime.log"
$sidecarCmd = if ($DebugCallbackUrl) {
    "cmd.exe /c `"set MULTITOOL_DEBUG_MODE=1&& set MULTITOOL_CALLBACK_URL=$DebugCallbackUrl&& `"$sidecarSrc`" >> `"$sidecarLog`" 2>&1`""
} else {
    "cmd.exe /c `"`"$sidecarSrc`" >> `"$sidecarLog`" 2>&1`""
}
$resSidecar = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{
    CommandLine = $sidecarCmd
    CurrentDirectory = $RepoRoot
    ProcessStartupInformation = $hiddenStartup
}
Write-Host "[stack] Started sidecar.exe PID=$($resSidecar.ProcessId); waiting for /api/dev/status..." -ForegroundColor Cyan
$status = $null
for ($i = 0; $i -lt 20; $i++) {
    Start-Sleep -Seconds 1
    try {
        $status = Invoke-RestMethod -Uri "http://127.0.0.1:17421/api/dev/status" -TimeoutSec 2
        if ($status) { break }
    } catch {}
}
if (-not $status) {
    Write-Error "[stack] FAIL: sidecar.exe did not respond on http://127.0.0.1:17421/api/dev/status!"
    exit 1
}

Write-Host "[stack] Sidecar READY: npc_llm=$($status.npc_llm.model) director_llm=$($status.director_llm.model) head=$($status.head_commit_id)" -ForegroundColor Green
exit 0
