@echo off
setlocal EnableExtensions

if "%GITQUAY_PROJECT_PATH%"=="" (
    echo Error: GITQUAY_PROJECT_PATH is not set. Aborting cleanup to prevent accidental deletion. 1>&2
    exit /b 1
)
if not exist "%GITQUAY_PROJECT_PATH%\" (
    echo Error: Project directory "%GITQUAY_PROJECT_PATH%" does not exist. 1>&2
    exit /b 1
)

set "CLEAN_FAILED=0"
echo Cleaning intermediate and generated files in "%GITQUAY_PROJECT_PATH%"...

if not exist "%GITQUAY_PROJECT_PATH%\Plugins\" goto :clean_project_dirs
call :is_reparse "%GITQUAY_PROJECT_PATH%\Plugins"
if "%IS_REPARSE%"=="1" (
    echo Skipping linked Plugins directory "%GITQUAY_PROJECT_PATH%\Plugins"...
    goto :clean_project_dirs
)
for /d %%P in ("%GITQUAY_PROJECT_PATH%\Plugins\*") do (
    call :clean_plugin_dir "%%~fP"
)

:clean_project_dirs
for %%D in (Intermediate DerivedDataCache Saved Binaries .vs Build Script) do (
    if exist "%GITQUAY_PROJECT_PATH%\%%D\" call :remove_dir "%GITQUAY_PROJECT_PATH%\%%D"
)

if exist "%GITQUAY_PROJECT_PATH%\*.sln" (
    echo Removing solution files in "%GITQUAY_PROJECT_PATH%"...
    del /f /q "%GITQUAY_PROJECT_PATH%\*.sln"
    if errorlevel 1 set "CLEAN_FAILED=1"
    if exist "%GITQUAY_PROJECT_PATH%\*.sln" (
        echo Error: Failed to remove one or more .sln files in "%GITQUAY_PROJECT_PATH%". 1>&2
        set "CLEAN_FAILED=1"
    )
)

if not "%CLEAN_FAILED%"=="0" (
    echo Error: One or more intermediate files or directories could not be removed. Close any locking processes and retry. 1>&2
    exit /b 1
)

echo Cleanup complete.
exit /b 0

:clean_plugin_dir
call :is_reparse "%~1"
if "%IS_REPARSE%"=="1" (
    echo Skipping linked plugin directory "%~1"...
    exit /b 0
)
if exist "%~1\Intermediate\" call :remove_dir "%~1\Intermediate"
exit /b 0

:is_reparse
set "IS_REPARSE=0"
set "ITEM_ATTR="
for %%A in ("%~1") do set "ITEM_ATTR=%%~aA"
if "%ITEM_ATTR%"=="" exit /b 0
if not "%ITEM_ATTR:l=%"=="%ITEM_ATTR%" set "IS_REPARSE=1"
exit /b 0

:remove_dir
call :is_reparse "%~1"
if "%IS_REPARSE%"=="1" (
    echo Skipping linked directory "%~1"...
    exit /b 0
)
echo Removing "%~1"...
rmdir /s /q "%~1"
if errorlevel 1 set "CLEAN_FAILED=1"
if exist "%~1\" (
    echo Error: Failed to remove directory "%~1". 1>&2
    set "CLEAN_FAILED=1"
)
exit /b 0
