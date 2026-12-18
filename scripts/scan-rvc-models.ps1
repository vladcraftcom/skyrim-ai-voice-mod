param(
    [string]$ModelsDir = ""
)
$ErrorActionPreference = "Stop"
$ProjectRoot = (Resolve-Path "$PSScriptRoot\..").Path
if (-not $ModelsDir) {
    $ModelsDir = Join-Path $ProjectRoot "data\rvc_models"
}

New-Item -ItemType Directory -Force (Join-Path $ModelsDir "en"), (Join-Path $ModelsDir "ru") | Out-Null

$manifest = @{ en = [ordered]@{}; ru = [ordered]@{} }
foreach ($lang in @("en", "ru")) {
    $langDir = Join-Path $ModelsDir $lang
    Get-ChildItem $langDir -ErrorAction SilentlyContinue | ForEach-Object {
        if (-not $_.PSIsContainer -and $_.Extension -ieq ".pth") {
            $vt = $_.BaseName.Trim().ToLowerInvariant()
            $idx = Join-Path $langDir ($_.BaseName + ".index")
            $entry = [ordered]@{
                voice_type = $vt
                lang       = $lang
                model_name = $_.BaseName
                pth_path   = $_.FullName
                f0_up_key  = 0
                index_rate = 0.65
            }
            if (Test-Path $idx) { $entry["index_path"] = $idx }
            $manifest[$lang][$vt] = $entry
        } elseif ($_.PSIsContainer) {
            $vt = $_.Name.Trim().ToLowerInvariant()
            $pth = Get-ChildItem $_.FullName -Filter "*.pth" -File | Select-Object -First 1
            if ($pth) {
                $idx = Get-ChildItem $_.FullName -Filter "*.index" -File | Select-Object -First 1
                $entry = [ordered]@{
                    voice_type = $vt
                    lang       = $lang
                    model_name = $pth.BaseName
                    pth_path   = $pth.FullName
                    f0_up_key  = 0
                    index_rate = 0.65
                }
                if ($idx) { $entry["index_path"] = $idx.FullName }
                $manifest[$lang][$vt] = $entry
            }
        }
    }
}

$manifestPath = Join-Path $ModelsDir "manifest.json"
$jsonBody = $manifest | ConvertTo-Json -Depth 6
[System.IO.File]::WriteAllText($manifestPath, $jsonBody, (New-Object System.Text.UTF8Encoding($false)))
$enCount = $manifest.en.Count
$ruCount = $manifest.ru.Count
$total = $enCount + $ruCount
Write-Host "RVC_MODELS_SCANNED: en=$enCount ru=$ruCount total=$total manifest=$manifestPath"

if ($env:MULTITOOL_DEBUG_MODE -eq "1" -and $env:MULTITOOL_CALLBACK_URL) {
    $cbPayload = @{
        uuid  = [guid]::NewGuid().ToString()
        type  = "notification"
        label = "voice:rvc_models_scanned"
        text  = (@{ en_count = $enCount; ru_count = $ruCount; total_models = $total; manifest_path = $manifestPath } | ConvertTo-Json -Compress)
    } | ConvertTo-Json -Compress
    try { Invoke-RestMethod -Uri $env:MULTITOOL_CALLBACK_URL -Method Post -ContentType "application/json" -Body $cbPayload | Out-Null } catch {}
}
