param(
    [switch]$Install
)
$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
$Sdk = if ($env:ANDROID_HOME) { $env:ANDROID_HOME } else { "$env:LOCALAPPDATA\Android\Sdk" }
$BuildTools = "$Sdk\build-tools\36.0.0"
$AndroidJar = "$Sdk\platforms\android-37.0\android.jar"
$Adb = "$Sdk\platform-tools\adb.exe"
$JdkBin = "C:\Program Files\Eclipse Adoptium\jdk-21.0.13.10002-hotspot\bin"
$Javac = "$JdkBin\javac.exe"
$Keytool = "$JdkBin\keytool.exe"

$OutDir = "$Root\app\build\outputs\apk\debug"
$WorkDir = "$Root\app\build\intermediates"
New-Item -ItemType Directory -Force -Path $OutDir, "$WorkDir\res", "$WorkDir\gen", "$WorkDir\classes", "$WorkDir\dex" | Out-Null

$ResDir = "$Root\app\src\main\res"
$Manifest = "$Root\app\src\main\AndroidManifest.xml"
$JavaDir = "$Root\app\src\main\java"

Write-Host "[1/6] Compiling resources with aapt2..."
& "$BuildTools\aapt2.exe" compile --dir $ResDir -o "$WorkDir\res\resources.zip"
if ($LASTEXITCODE -ne 0) { throw "aapt2 compile failed" }

Write-Host "[2/6] Linking base APK and generating R.java..."
$UnsignedApk = "$WorkDir\app-unsigned.apk"
& "$BuildTools\aapt2.exe" link `
    -I $AndroidJar `
    --manifest $Manifest `
    --java "$WorkDir\gen" `
    -o $UnsignedApk `
    "$WorkDir\res\resources.zip"
if ($LASTEXITCODE -ne 0) { throw "aapt2 link failed" }

Write-Host "[3/6] Compiling Java sources with JDK 21..."
$AppJavaFiles = Get-ChildItem -Path $JavaDir -Recurse -Filter "*.java" | Select-Object -ExpandProperty FullName
$GenFiles = Get-ChildItem -Path "$WorkDir\gen" -Recurse -Filter "*.java" | Select-Object -ExpandProperty FullName
$CompileArgs = @("--release", "11", "-classpath", $AndroidJar, "-d", "$WorkDir\classes") + $AppJavaFiles + $GenFiles
& $Javac @CompileArgs
if ($LASTEXITCODE -ne 0) { throw "javac failed" }

Write-Host "[4/6] Converting bytecode to DEX with d8..."
$ClassFiles = Get-ChildItem -Path "$WorkDir\classes" -Recurse -Filter "*.class" | Select-Object -ExpandProperty FullName
& "$BuildTools\d8.bat" --min-api 28 --lib $AndroidJar --output "$WorkDir\dex" @ClassFiles
if ($LASTEXITCODE -ne 0) { throw "d8 failed" }

Write-Host "[5/6] Packaging classes.dex and aligning APK..."
Add-Type -AssemblyName System.IO.Compression.FileSystem
$Zip = [System.IO.Compression.ZipFile]::Open($UnsignedApk, 'Update')
$Entry = $Zip.GetEntry("classes.dex")
if ($Entry) { $Entry.Delete() }
[System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($Zip, "$WorkDir\dex\classes.dex", "classes.dex") | Out-Null
$Zip.Dispose()

$AlignedApk = "$WorkDir\app-aligned.apk"
if (Test-Path $AlignedApk) { Remove-Item $AlignedApk -Force }
& "$BuildTools\zipalign.exe" -f -p 4 $UnsignedApk $AlignedApk
if ($LASTEXITCODE -ne 0) { throw "zipalign failed" }

Write-Host "[6/6] Signing debug APK with apksigner..."
$Keystore = "$WorkDir\debug.keystore"
if (-not (Test-Path $Keystore)) {
    & $Keytool -genkeypair -v -keystore $Keystore -storepass android -alias androiddebugkey -keypass android -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=SkyrimAI,O=Debug,C=US" | Out-Null
}
$FinalApk = "$OutDir\app-debug.apk"
& "$BuildTools\apksigner.bat" sign --ks $Keystore --ks-pass pass:android --ks-key-alias androiddebugkey --key-pass pass:android --out $FinalApk $AlignedApk
if ($LASTEXITCODE -ne 0) { throw "apksigner failed" }

$Info = Get-Item $FinalApk
Write-Host "SUCCESS: Built $($Info.FullName) ($($Info.Length) bytes)"

if ($Install) {
    Write-Host "[ADB] Setting up adb reverse tcp:17421 tcp:17421..."
    & $Adb reverse tcp:17421 tcp:17421
    Write-Host "[ADB] Installing APK to connected device..."
    & $Adb install -r $FinalApk
    if ($LASTEXITCODE -ne 0) { throw "adb install failed" }
    Write-Host "[ADB] Launching Skyrim AI Companion..."
    & $Adb shell am start -n com.skyrimai.companion/.MainActivity
}
