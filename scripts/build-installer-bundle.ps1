param(
    [string]$ReleaseDir = "core\target\release",
    [string]$OutDir = "dist\SkyrimAIVoiceMod-Installer"
)

$ErrorActionPreference = "Stop"

$payloadDir = Join-Path $OutDir "payload"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $payloadDir "Data\SKSE\Plugins") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $payloadDir "Data\Textures\Interface\Books") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $payloadDir "Data\Interface") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $payloadDir "SkyrimAIVoiceMod\worlds\skyrim") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $payloadDir "SkyrimAIVoiceMod\mobile") | Out-Null

Copy-Item -Force (Join-Path $ReleaseDir "skyrim-ai-installer.exe") (Join-Path $OutDir "skyrim-ai-installer.exe")
Copy-Item -Force (Join-Path $ReleaseDir "Uninstall_SkyrimAIVoiceMod.exe") (Join-Path $payloadDir "Uninstall_SkyrimAIVoiceMod.exe")
Copy-Item -Force (Join-Path $ReleaseDir "sidecar.exe") (Join-Path $payloadDir "SkyrimAIVoiceMod\sidecar.exe")
Copy-Item -Force (Join-Path $ReleaseDir "skyrim-ai-launcher.exe") (Join-Path $payloadDir "SkyrimAIVoiceMod\skyrim-ai-launcher.exe")
Copy-Item -Force "plugin\build\Release\SkyrimAIVoiceMod.dll" (Join-Path $payloadDir "Data\SKSE\Plugins\SkyrimAIVoiceMod.dll")
if (Test-Path "SkyrimAIVoiceMod\SKSE\Plugins\SkyrimAIVoiceMod_mic.png") {
    Copy-Item -Force "SkyrimAIVoiceMod\SKSE\Plugins\SkyrimAIVoiceMod_mic.png" (Join-Path $payloadDir "Data\SKSE\Plugins\SkyrimAIVoiceMod_mic.png")
}
Copy-Item -Force "worlds\skyrim\world_pack.json" (Join-Path $payloadDir "SkyrimAIVoiceMod\worlds\skyrim\world_pack.json")

$sealCandidates = @(
    "plugin\assets\SkyrimAIVoiceMod_Seal.dds",
    "C:\Program Files (x86)\Steam\steamapps\common\Skyrim Special Edition\Data\Textures\Interface\Books\SkyrimAIVoiceMod_Seal.dds"
)
foreach ($c in $sealCandidates) {
    if (Test-Path $c) {
        Copy-Item -Force $c (Join-Path $payloadDir "Data\Textures\Interface\Books\SkyrimAIVoiceMod_Seal.dds")
        break
    }
}

$fontCandidates = @(
    "plugin\assets\Interface\fontconfig.txt",
    "plugin\assets\fontconfig.txt",
    "C:\Program Files (x86)\Steam\steamapps\common\Skyrim Special Edition\Data\Interface\fontconfig.txt"
)
foreach ($c in $fontCandidates) {
    if (Test-Path $c) {
        Copy-Item -Force $c (Join-Path $payloadDir "Data\Interface\fontconfig.txt")
        break
    }
}

$espCandidates = @(
    "plugin\assets\SkyrimAIVoiceMod.esp",
    "SkyrimAIVoiceMod\SkyrimAIVoiceMod.esp",
    "C:\Program Files (x86)\Steam\steamapps\common\Skyrim Special Edition\Data\SkyrimAIVoiceMod.esp"
)
foreach ($c in $espCandidates) {
    if (Test-Path $c) {
        Copy-Item -Force $c (Join-Path $payloadDir "Data\SkyrimAIVoiceMod.esp")
        break
    }
}

$apkCandidates = @(
    "mobile\android\app\build\outputs\apk\debug\app-debug.apk"
)
foreach ($c in $apkCandidates) {
    if (Test-Path $c) {
        Copy-Item -Force $c (Join-Path $payloadDir "SkyrimAIVoiceMod\mobile\SkyrimAICompanion.apk")
        break
    }
}

Write-Host "Staged installer bundle at $OutDir"
Get-ChildItem -Recurse $OutDir -File | Select-Object FullName, Length
