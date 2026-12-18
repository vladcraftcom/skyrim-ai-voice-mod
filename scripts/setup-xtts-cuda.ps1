param(
    [switch]$SkipModelWarmup
)
$ErrorActionPreference = "Stop"
$ProjectRoot = (Resolve-Path "$PSScriptRoot\..").Path
$ToolsDir = Join-Path $ProjectRoot "tools"
$UvDir = Join-Path $ToolsDir "uv"
$UvExe = Join-Path $UvDir "uv.exe"
$FfmpegDir = Join-Path $ToolsDir "ffmpeg"
$FfmpegExe = Join-Path $FfmpegDir "ffmpeg.exe"
$XttsDir = Join-Path $ToolsDir "xtts_server"
$VenvDir = Join-Path $XttsDir ".venv"

New-Item -ItemType Directory -Force $UvDir, $FfmpegDir, $XttsDir | Out-Null

# 1. Portable uv (manages Python 3.11 + CUDA PyTorch wheels cleanly without touching system PATH)
if (-not (Test-Path $UvExe)) {
    Write-Host "[1/4] Downloading portable uv..."
    $uvZip = Join-Path $UvDir "uv.zip"
    Invoke-WebRequest -Uri "https://github.com/astral-sh/uv/releases/latest/download/uv-x86_64-pc-windows-msvc.zip" -OutFile $uvZip -UseBasicParsing
    Expand-Archive -Path $uvZip -DestinationPath $UvDir -Force
    Remove-Item $uvZip -Force
}

# 2. Python 3.11 venv + PyTorch CUDA (cu124 wheel bundles CUDA runtime DLLs — no CUDA Toolkit install needed!)
if (-not (Test-Path (Join-Path $VenvDir "Scripts\python.exe"))) {
    Write-Host "[2/4] Creating Python 3.11 venv via uv..."
    & $UvExe venv --python 3.11 $VenvDir
    if ($LASTEXITCODE -ne 0) { throw "uv venv failed" }
}
$VenvPython = Join-Path $VenvDir "Scripts\python.exe"

Write-Host "[3/4] Installing PyTorch CUDA (cu124) + coqui-tts + FastAPI + imageio-ffmpeg..."
& $UvExe pip install --python $VenvPython --index-url https://download.pytorch.org/whl/cu124 torch==2.5.1+cu124 torchaudio==2.5.1+cu124
if ($LASTEXITCODE -ne 0) { throw "PyTorch CUDA install failed" }

& $UvExe pip install --python $VenvPython "coqui-tts>=0.25.0" fastapi uvicorn soundfile numpy "transformers<4.47" imageio-ffmpeg
if ($LASTEXITCODE -ne 0) { throw "coqui-tts install failed" }

# Copy bundled ffmpeg from imageio-ffmpeg into tools/ffmpeg/ffmpeg.exe for pure-Rust BSA extractor
if (-not (Test-Path $FfmpegExe)) {
    $bundledFf = & $VenvPython -c "import imageio_ffmpeg; print(imageio_ffmpeg.get_ffmpeg_exe())"
    if ($bundledFf -and (Test-Path $bundledFf)) {
        Copy-Item -Force $bundledFf $FfmpegExe
        Write-Host "Provisioned portable ffmpeg at $FfmpegExe"
    }
}

# 4. Verify CUDA availability on RTX GPU
Write-Host "[4/4] Verifying PyTorch CUDA..."
& $VenvPython -c "import torch; print('TORCH:', torch.__version__, 'CUDA_AVAILABLE:', torch.cuda.is_available(), 'GPU:', torch.cuda.get_device_name(0) if torch.cuda.is_available() else 'none')"
if ($LASTEXITCODE -ne 0) { throw "PyTorch CUDA verification failed" }

Write-Host "Setup complete! Start server with: $VenvPython $XttsDir\server.py"
