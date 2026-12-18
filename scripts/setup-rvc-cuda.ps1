$ErrorActionPreference = "Stop"
$ProjectRoot = (Resolve-Path "$PSScriptRoot\..").Path
$ToolsDir = Join-Path $ProjectRoot "tools"
$UvExe = Join-Path $ToolsDir "uv\uv.exe"
$RvcDir = Join-Path $ToolsDir "rvc_server"
$VenvDir = Join-Path $RvcDir ".venv"

New-Item -ItemType Directory -Force (Join-Path $ToolsDir "uv"), $RvcDir | Out-Null

if (-not (Test-Path $UvExe)) {
    Write-Host "[1/3] Downloading portable uv..."
    $uvZip = Join-Path $ToolsDir "uv\uv.zip"
    Invoke-WebRequest -Uri "https://github.com/astral-sh/uv/releases/latest/download/uv-x86_64-pc-windows-msvc.zip" -OutFile $uvZip -UseBasicParsing
    Expand-Archive -Path $uvZip -DestinationPath (Join-Path $ToolsDir "uv") -Force
    Remove-Item $uvZip -Force
}

if (-not (Test-Path (Join-Path $VenvDir "Scripts\python.exe"))) {
    Write-Host "[2/3] Creating Python 3.10 venv for RVC server via uv (required by fairseq==0.12.2)..."
    & $UvExe venv --python 3.10 $VenvDir
    if ($LASTEXITCODE -ne 0) { throw "uv venv failed" }
}
$VenvPython = Join-Path $VenvDir "Scripts\python.exe"

Write-Host "[3/3] Installing PyTorch CUDA (cu124) + rvc-python + FastAPI + Uvicorn..."
& $UvExe pip install --python $VenvPython --index-url https://download.pytorch.org/whl/cu124 torch==2.5.1+cu124 torchaudio==2.5.1+cu124
if ($LASTEXITCODE -ne 0) { throw "PyTorch CUDA install failed" }

& $UvExe pip install --python $VenvPython rvc-python fastapi "uvicorn[standard]" soundfile numpy
if ($LASTEXITCODE -ne 0) { throw "rvc-python install failed" }

& $VenvPython -c "import torch; print('RVC_TORCH:', torch.__version__, 'CUDA:', torch.cuda.is_available(), 'GPU:', torch.cuda.get_device_name(0) if torch.cuda.is_available() else 'none')"
Write-Host "RVC setup complete! Start with: $VenvPython $RvcDir\server.py"
