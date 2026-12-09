@echo off
setlocal EnableExtensions

if "%GITQUAY_ENGINE_PATH%"=="" (
    echo Error: GITQUAY_ENGINE_PATH is not set. Configure Unreal Engine path for this project. 1>&2
    exit /b 1
)
if "%GITQUAY_PROJECT_NAME%"=="" (
    echo Error: GITQUAY_PROJECT_NAME is not set. 1>&2
    exit /b 1
)
if "%GITQUAY_PROJECT_FILE%"=="" (
    echo Error: GITQUAY_PROJECT_FILE is not set. 1>&2
    exit /b 1
)

call "%GITQUAY_ENGINE_PATH%\Engine\Build\BatchFiles\Build.bat" "%GITQUAY_PROJECT_NAME%Editor" Win64 Development "%GITQUAY_PROJECT_FILE%" -waitmutex
exit /b %ERRORLEVEL%
