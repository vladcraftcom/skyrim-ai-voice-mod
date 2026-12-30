param(
    [string]$PythonVersion = "3.11"
)
$ErrorActionPreference = "Stop"
$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
$UvBin = Join-Path $RepoRoot "tools\uv\uv.exe"
if (-not (Test-Path $UvBin)) { $UvBin = "uv" }
$VenvDir = Join-Path $RepoRoot "tools\omnivoice_server\.venv"
$VenvPy = Join-Path $VenvDir "Scripts\python.exe"

Write-Host "[setup-omnivoice] Creating Python $PythonVersion venv at $VenvDir..."
& $UvBin venv --python $PythonVersion $VenvDir
if ($LASTEXITCODE -ne 0) { throw "uv venv failed" }

Write-Host "[setup-omnivoice] Installing PyTorch CUDA 12.8 + k2-fsa/OmniVoice + FastAPI..."
& $UvBin pip install --python $VenvPy `
    --extra-index-url https://download.pytorch.org/whl/cu128 `
    --index-strategy unsafe-best-match `
    "torch==2.8.0+cu128" "torchaudio==2.8.0+cu128" omnivoice fastapi uvicorn soundfile numpy
if ($LASTEXITCODE -ne 0) { throw "uv pip install failed" }

Write-Host "[setup-omnivoice] OmniVoice CUDA environment ready!"
