param(
    [string]$OutputPath = "data\logs\playtest_videos\playtest.mp4",
    [int]$Fps = 10,
    [int]$MaxDurationSecs = 180,
    [int]$OutputIdx = 0
)

$ErrorActionPreference = "Stop"
$dir = Split-Path -Parent $OutputPath
if ($dir -and -not (Test-Path $dir)) {
    New-Item -ItemType Directory -Path $dir -Force | Out-Null
}

$ff = Get-Command ffmpeg -ErrorAction SilentlyContinue
if (-not $ff) {
    throw "ffmpeg not found in PATH"
}

Write-Output "RECORD_START output=$OutputPath fps=$Fps max_secs=$MaxDurationSecs method=ddagrab"
& $ff.Source -y -f lavfi -i "ddagrab=output_idx=${OutputIdx}:framerate=${Fps}:draw_mouse=0" -t $MaxDurationSecs -vf "hwdownload,format=bgra,scale=1280:-2,format=yuv420p" -c:v libx264 -preset ultrafast -crf 24 -movflags +faststart $OutputPath
Write-Output "RECORD_DONE exit=$LASTEXITCODE output=$OutputPath"
