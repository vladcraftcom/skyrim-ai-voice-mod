param(
    [string]$Only = ""
)
$ErrorActionPreference = "Stop"
$ProjectRoot = (Resolve-Path "$PSScriptRoot\..").Path
$ModelsRoot = Join-Path $ProjectRoot "data\rvc_models"
$SourcesPath = Join-Path $ModelsRoot "sources.json"
$Catalog = Get-Content $SourcesPath -Raw | ConvertFrom-Json
$OnlyList = if ($Only.Trim()) { $Only.Split(",") | ForEach-Object { $_.Trim().ToLowerInvariant() } | Where-Object { $_ } } else { @() }

foreach ($m in $Catalog.models) {
    if ($OnlyList.Count -gt 0 -and ($OnlyList -notcontains $m.voice_type.ToLowerInvariant())) {
        continue
    }
    $targetDir = Join-Path $ModelsRoot "$($m.lang)\$($m.voice_type)"
    New-Item -ItemType Directory -Force $targetDir | Out-Null

    $existingPth = Get-ChildItem $targetDir -Filter "*.pth" -File -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($existingPth) {
        Write-Host "[SKIP] $($m.voice_type) already downloaded: $($existingPth.Name)"
        continue
    }

    $zipPath = Join-Path $targetDir "$($m.voice_type).zip"
    Write-Host "[DOWNLOAD] $($m.display_name) ($($m.size_mb) MB) -> $zipPath"
    curl.exe -L --fail --retry 3 -o $zipPath $m.url
    if ($LASTEXITCODE -ne 0) { throw "Download failed for $($m.voice_type)" }

    $tmpExtract = Join-Path $targetDir "_extract"
    if (Test-Path $tmpExtract) { Remove-Item -Recurse -Force $tmpExtract }
    Expand-Archive -Path $zipPath -DestinationPath $tmpExtract -Force

    $pth = Get-ChildItem $tmpExtract -Recurse -Filter "*.pth" -File | Select-Object -First 1
    $idx = Get-ChildItem $tmpExtract -Recurse -Filter "*.index" -File | Select-Object -First 1
    if (-not $pth) { throw "No .pth found inside $($m.url)" }

    Copy-Item -Force $pth.FullName (Join-Path $targetDir $pth.Name)
    if ($idx) { Copy-Item -Force $idx.FullName (Join-Path $targetDir $idx.Name) }
    Remove-Item -Recurse -Force $tmpExtract
    Remove-Item -Force $zipPath
    Write-Host "[OK] Extracted $($m.voice_type): pth=$($pth.Name) idx=$(if ($idx) { $idx.Name } else { 'none' })"
}

& "$PSScriptRoot\scan-rvc-models.ps1" -ModelsDir $ModelsRoot
$manifestPath = Join-Path $ModelsRoot "manifest.json"
$manifestObj = Get-Content $manifestPath -Raw | ConvertFrom-Json
$enCount = ($manifestObj.en.PSObject.Properties | Measure-Object).Count
$ruCount = ($manifestObj.ru.PSObject.Properties | Measure-Object).Count
$total = $enCount + $ruCount
Write-Host "RVC_POOL_CATALOGED: en=$enCount ru=$ruCount total=$total manifest=$manifestPath"

if ($env:MULTITOOL_DEBUG_MODE -eq "1" -and $env:MULTITOOL_CALLBACK_URL) {
    $cbPayload = @{
        uuid  = [guid]::NewGuid().ToString()
        type  = "notification"
        label = "voice:rvc_pool_cataloged"
        text  = (@{ en_models = $enCount; ru_models = $ruCount; total_models = $total; manifest_path = $manifestPath } | ConvertTo-Json -Compress)
    } | ConvertTo-Json -Compress
    try { Invoke-RestMethod -Uri $env:MULTITOOL_CALLBACK_URL -Method Post -ContentType "application/json" -Body $cbPayload | Out-Null } catch {}
}
