@echo off
setlocal enabledelayedexpansion

echo ========================================
echo Skyrim AI Voice Mod - Build Script
echo ========================================
echo.

:: Находим Visual Studio
set "VS_PATH="
set "VS_FOUND=0"

if exist "C:\Program Files\Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars64.bat" (
    set "VS_PATH=C:\Program Files\Microsoft Visual Studio\2022\Community"
    set "VS_FOUND=1"
)
if exist "C:\Program Files\Microsoft Visual Studio\2022\Professional\VC\Auxiliary\Build\vcvars64.bat" (
    set "VS_PATH=C:\Program Files\Microsoft Visual Studio\2022\Professional"
    set "VS_FOUND=1"
)
if exist "C:\Program Files\Microsoft Visual Studio\2022\Enterprise\VC\Auxiliary\Build\vcvars64.bat" (
    set "VS_PATH=C:\Program Files\Microsoft Visual Studio\2022\Enterprise"
    set "VS_FOUND=1"
)

if !VS_FOUND! EQU 0 (
    echo ERROR: Visual Studio 2022 not found!
    echo Please install Visual Studio 2022 with "Desktop development with C++" workload.
    pause
    exit /b 1
)

echo Using Visual Studio at: !VS_PATH!
echo.

:: Проверяем CMake
where cmake >nul 2>&1
if %ERRORLEVEL% NEQ 0 (
    echo CMake not found in PATH. Checking standard installation path...
    if exist "C:\Program Files\CMake\bin\cmake.exe" (
        echo CMake found. Adding to PATH for this session...
        set "PATH=%PATH%;C:\Program Files\CMake\bin"
    ) else (
        echo ERROR: CMake not found!
        echo Please install CMake or add it to PATH.
        echo Run setup.bat to install dependencies.
        pause
        exit /b 1
    )
)

echo CMake found.
cmake --version
echo.

:: Проверяем CommonLibSSE-NG
set "COMMONLIB_PATH=..\..\tools\CommonLibSSE-NG"
if not exist "!COMMONLIB_PATH!" (
    echo ERROR: CommonLibSSE-NG not found at: !COMMONLIB_PATH!
    echo Please run setup.bat first or clone CommonLibSSE-NG manually.
    pause
    exit /b 1
)

echo CommonLibSSE-NG found at: !COMMONLIB_PATH!
echo.

:: Создаём папку build если её нет
if not exist "build" (
    echo Creating build directory...
    mkdir build
)

cd build

:: Настраиваем окружение Visual Studio
echo Setting up Visual Studio environment...
call "!VS_PATH!\VC\Auxiliary\Build\vcvars64.bat"
if %ERRORLEVEL% NEQ 0 (
    echo ERROR: Failed to setup Visual Studio environment!
    pause
    exit /b 1
)

:: Запускаем CMake конфигурацию
echo.
echo ========================================
echo Configuring project with CMake...
echo ========================================
cmake .. -DCommonLibSSE_PATH="../../tools/CommonLibSSE-NG" -A x64 -DBUILD_TESTS=OFF -DENABLE_SKYRIM_VR=OFF
if %ERRORLEVEL% NEQ 0 (
    echo.
    echo ERROR: CMake configuration failed!
    pause
    exit /b 1
)

:: Собираем проект
echo.
echo ========================================
echo Building project...
echo ========================================
cmake --build . --config Release
if %ERRORLEVEL% NEQ 0 (
    echo.
    echo ERROR: Build failed!
    pause
    exit /b 1
)

:: Проверяем результат
echo.
echo ========================================
:: Проверяем DLL в build директории (до перехода)
set "BUILD_CHECK_DIR=%CD%"
set "DLL_CHECK_PATH=%BUILD_CHECK_DIR%\Release\SkyrimAIVoiceMod.dll"
if exist "!DLL_CHECK_PATH!" (
    echo Build successful!
    echo.
    echo Creating mod package...
    
    :: Сохраняем абсолютный путь к build директории (до перехода)
    for %%I in ("%CD%") do set "BUILD_DIR=%%~fI"
    set "DLL_SOURCE=!BUILD_DIR!\Release\SkyrimAIVoiceMod.dll"
    
    :: Переходим в корень проекта
    cd ..\..
    set "PROJECT_ROOT=%CD%"
    
    :: Удаляем старую папку если существует (для пересоздания с новым DLL)
    if exist "SkyrimAIVoiceMod" (
        echo Removing old mod directory...
        rmdir /s /q "SkyrimAIVoiceMod"
    )
    
    :: Создаём структуру папок
    mkdir "SkyrimAIVoiceMod\SKSE\Plugins"
    
    :: Копируем DLL (используем абсолютный путь, /Y для перезаписи)
    if not exist "!DLL_SOURCE!" (
        echo ERROR: DLL not found at: !DLL_SOURCE!
        pause
        exit /b 1
    )
    
    copy /Y "!DLL_SOURCE!" "SkyrimAIVoiceMod\SKSE\Plugins\"
    if !ERRORLEVEL! NEQ 0 (
        echo ERROR: Failed to copy DLL!
        pause
        exit /b 1
    )
    
    echo DLL copied to mod structure.
    
    :: Архивируем в ZIP
    echo Creating ZIP archive...
    
    :: Проверяем что папка существует
    if not exist "SkyrimAIVoiceMod" (
        echo ERROR: Mod directory not found after copy!
        pause
        exit /b 1
    )
    
    :: Удаляем старый ZIP если существует (для пересоздания с новым содержимым)
    if exist "SkyrimAIVoiceMod.zip" (
        echo Removing old ZIP archive...
        del /F /Q "SkyrimAIVoiceMod.zip"
    )
    
    :: Проверяем наличие 7-Zip или используем PowerShell
    where 7z >nul 2>&1
    if !ERRORLEVEL! EQU 0 (
        :: Используем 7-Zip
        7z a -tzip "SkyrimAIVoiceMod.zip" "SkyrimAIVoiceMod\*" -r
    ) else (
        :: Используем PowerShell для создания ZIP (используем Get-Location для получения текущей директории)
        powershell -NoProfile -Command "$currentDir = (Get-Location).Path; $modPath = Join-Path $currentDir 'SkyrimAIVoiceMod'; $zipPath = Join-Path $currentDir 'SkyrimAIVoiceMod.zip'; Write-Host \"Current dir: $currentDir\"; Write-Host \"Mod path: $modPath\"; Write-Host \"ZIP path: $zipPath\"; if (Test-Path $modPath) { Write-Host \"Found mod directory\"; if (Test-Path $zipPath) { Remove-Item $zipPath -Force }; Compress-Archive -Path $modPath -DestinationPath $zipPath -Force; if (Test-Path $zipPath) { Write-Host \"ZIP created successfully\" } else { Write-Host \"ERROR: ZIP was not created\"; exit 1 } } else { Write-Host \"ERROR: Mod directory not found at $modPath\"; exit 1 }"
    )
    
    if !ERRORLEVEL! NEQ 0 (
        echo WARNING: Failed to create ZIP archive!
        echo Mod files are in: %PROJECT_ROOT%\SkyrimAIVoiceMod\
    ) else (
        if exist "SkyrimAIVoiceMod.zip" (
            echo ZIP archive created: %PROJECT_ROOT%\SkyrimAIVoiceMod.zip
        ) else (
            echo WARNING: ZIP file was not created!
        )
    )
    
    echo.
    echo ========================================
    echo Mod package ready!
    echo.
    echo Files:
    echo   - %PROJECT_ROOT%\SkyrimAIVoiceMod\SKSE\Plugins\SkyrimAIVoiceMod.dll
    if exist "SkyrimAIVoiceMod.zip" (
        echo   - %PROJECT_ROOT%\SkyrimAIVoiceMod.zip (for MO2 installation)
    )
    echo.
    echo To install:
    echo   1. Install SkyrimAIVoiceMod.zip via Mod Organizer 2
    echo   2. Or copy SkyrimAIVoiceMod folder to your mods directory
    echo ========================================
) else (
    echo WARNING: DLL not found in build\Release\ directory!
    echo Please check the build output above for errors.
    echo Expected location: !DLL_CHECK_PATH!
)
echo ========================================

pause


