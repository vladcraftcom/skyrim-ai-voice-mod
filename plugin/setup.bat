@echo off
setlocal enabledelayedexpansion

echo ========================================
echo Skyrim AI Voice Mod - Setup Script
echo ========================================
echo.

set "ERRORS=0"

:: Проверка CMake
echo [1/3] Checking CMake...
where cmake >nul 2>&1
if %ERRORLEVEL% NEQ 0 (
    echo CMake not found in PATH. Checking if installed...
    :: Проверяем стандартные пути установки
    if exist "C:\Program Files\CMake\bin\cmake.exe" (
        echo CMake found but not in PATH. Adding to PATH for this session...
        set "PATH=%PATH%;C:\Program Files\CMake\bin"
        cmake --version
        echo WARNING: CMake is installed but not in system PATH.
        echo Please add C:\Program Files\CMake\bin to your system PATH.
    ) else (
        echo CMake not found. Installing...
        winget install --id Kitware.CMake --silent --accept-package-agreements --accept-source-agreements
        if %ERRORLEVEL% NEQ 0 (
            echo ERROR: Failed to install CMake via winget.
            echo Please install CMake manually from https://cmake.org/download/
            set /a ERRORS+=1
        ) else (
            echo CMake installed successfully.
            echo WARNING: Please restart your terminal/command prompt after installation.
        )
    )
) else (
    cmake --version
    echo CMake is already installed.
)
echo.

:: Проверка Visual Studio 2022
echo [2/3] Checking Visual Studio 2022...
set "VS_FOUND=0"
set "VS_PATH="

:: Проверяем разные возможные пути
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
    echo Visual Studio 2022 not found.
    echo Please install Visual Studio 2022 with "Desktop development with C++" workload.
    echo Download: https://visualstudio.microsoft.com/downloads/
    set /a ERRORS+=1
) else (
    echo Visual Studio 2022 found at: !VS_PATH!
)
echo.

:: Проверка CommonLibSSE-NG
echo [3/3] Checking CommonLibSSE-NG...
set "COMMONLIB_PATH=..\..\tools\CommonLibSSE-NG"
if not exist "!COMMONLIB_PATH!" (
    echo CommonLibSSE-NG not found at: !COMMONLIB_PATH!
    echo.
    echo Cloning CommonLibSSE-NG...
    
    :: Создаём папку tools если её нет
    set "TOOLS_DIR=..\..\tools"
    if not exist "!TOOLS_DIR!" (
        echo Creating tools directory...
        mkdir "!TOOLS_DIR!"
    )
    
    :: Переходим в папку tools
    pushd "!TOOLS_DIR!"
    
    if not exist "CommonLibSSE-NG" (
        git clone https://github.com/CharmedBaryon/CommonLibSSE-NG.git
        if !ERRORLEVEL! NEQ 0 (
            echo ERROR: Failed to clone CommonLibSSE-NG.
            echo Please clone manually: git clone https://github.com/CharmedBaryon/CommonLibSSE-NG.git
            set /a ERRORS+=1
        ) else (
            echo CommonLibSSE-NG cloned successfully.
        )
    ) else (
        echo CommonLibSSE-NG already exists in tools directory.
    )
    
    :: Возвращаемся обратно
    popd
) else (
    echo CommonLibSSE-NG found at: !COMMONLIB_PATH!
)
echo.

:: Итоги
echo ========================================
set /a ERRORS_CHECK=!ERRORS!
if !ERRORS_CHECK! EQU 0 (
    echo Setup completed successfully!
    echo.
    echo Next steps:
    echo 1. If CMake was just installed, restart your terminal
    echo 2. Run build.bat to compile the plugin
) else (
    echo Setup completed with !ERRORS! error(s).
    echo Please fix the errors above and run setup.bat again.
)
echo ========================================

pause

