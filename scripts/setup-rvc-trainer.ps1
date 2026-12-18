<#
.SYNOPSIS
    Downloads base RVC v2 48k pretrained weights (f0G48k.pth, f0D48k.pth) for tools/rvc_trainer
    and verifies hubert_base.pt + rmvpe.pt availability (M46-3, journal#832).
#>
$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent $PSScriptRoot
$AssetsDir = Join-Path $Root "tools\rvc_trainer\assets\pretrained_v2"
New-Item -ItemType Directory -Force -Path $AssetsDir | Out-Null

$Downloads = @(
    @{
        Name = "f0G48k.pth"
        Url  = "https://huggingface.co/lj1995/VoiceConversionWebUI/resolve/main/pretrained_v2/f0G48k.pth"
    },
    @{
        Name = "f0D48k.pth"
        Url  = "https://huggingface.co/lj1995/VoiceConversionWebUI/resolve/main/pretrained_v2/f0D48k.pth"
    }
)

foreach ($item in $Downloads) {
    $dest = Join-Path $AssetsDir $item.Name
    if ((Test-Path $dest) -and ((Get-Item $dest).Length -gt 10000000)) {
        Write-Host "[OK] Already present: $dest ($((Get-Item $dest).Length) bytes)"
        continue
    }
    Write-Host "[DL] Fetching $($item.Name) from $($item.Url)..."
    $tmp = "$dest.part"
    Invoke-WebRequest -Uri $item.Url -OutFile $tmp -UseBasicParsing
    Move-Item -Force $tmp $dest
    Write-Host "[OK] Saved $dest ($((Get-Item $dest).Length) bytes)"
}

$VenvPy = Join-Path $Root "tools\rvc_server\.venv\Scripts\python.exe"
if (Test-Path $VenvPy) {
    & $VenvPy -c "import rvc_python, inspect, pathlib; p = pathlib.Path(inspect.getfile(rvc_python)).parent / 'base_model'; print('[OK] hubert_base.pt:', (p / 'hubert_base.pt').exists(), '| rmvpe.pt:', (p / 'rmvpe.pt').exists())"
} else {
    Write-Host "[WARN] tools/rvc_server/.venv not found yet; run scripts/setup-rvc-cuda.ps1 or use Docker."
}
Write-Host "[DONE] RVC v2 trainer assets ready."
