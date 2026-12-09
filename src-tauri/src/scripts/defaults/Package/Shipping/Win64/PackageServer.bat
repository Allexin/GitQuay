@echo off
setlocal EnableExtensions

if "%GITQUAY_ENGINE_PATH%"=="" (
    echo Error: GITQUAY_ENGINE_PATH is not set. Configure Unreal Engine path for this project. 1>&2
    exit /b 1
)
if "%GITQUAY_PROJECT_FILE%"=="" (
    echo Error: GITQUAY_PROJECT_FILE is not set. 1>&2
    exit /b 1
)
if "%GITQUAY_PROJECT_PATH%"=="" (
    echo Error: GITQUAY_PROJECT_PATH is not set. 1>&2
    exit /b 1
)

call "%GITQUAY_ENGINE_PATH%\Engine\Build\BatchFiles\RunUAT.bat" BuildCookRun -project="%GITQUAY_PROJECT_FILE%" -platform=Win64 -clientconfig=Shipping -serverconfig=Shipping -archivedirectory="%GITQUAY_PROJECT_PATH%\Build" -build -cook -CookMapsOnly -package -stage -archive -pak -allmaps -server -noclient
exit /b %ERRORLEVEL%
