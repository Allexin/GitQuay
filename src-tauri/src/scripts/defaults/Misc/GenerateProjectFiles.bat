@echo off
setlocal EnableExtensions

if "%GITQUAY_UBT_EXE%"=="" (
    echo Error: GITQUAY_UBT_EXE is not set. Configure Unreal Engine path for this project. 1>&2
    exit /b 1
)
if "%GITQUAY_PROJECT_FILE%"=="" (
    echo Error: GITQUAY_PROJECT_FILE is not set. 1>&2
    exit /b 1
)

if not "%GITQUAY_UBT_ASSEMBLY%"=="" (
    call "%GITQUAY_UBT_EXE%" "%GITQUAY_UBT_ASSEMBLY%" -projectfiles -project="%GITQUAY_PROJECT_FILE%" -game -rocket -progress
) else (
    call "%GITQUAY_UBT_EXE%" -projectfiles -project="%GITQUAY_PROJECT_FILE%" -game -rocket -progress
)
exit /b %ERRORLEVEL%
