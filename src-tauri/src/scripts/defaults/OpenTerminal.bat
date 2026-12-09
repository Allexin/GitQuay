@echo off
setlocal EnableExtensions

set "TARGET_DIR=%GITQUAY_PROJECT_PATH%"
if "%TARGET_DIR%"=="" set "TARGET_DIR=%GITQUAY_REPO_PATH%"
if "%TARGET_DIR%"=="" set "TARGET_DIR=%CD%"

echo Opening terminal in "%TARGET_DIR%"...

set "GIT_BASH="
if "%GITQUAY_GIT_EXE%"=="" goto :check_shell
for %%I in ("%GITQUAY_GIT_EXE%") do set "GIT_DIR=%%~dpI"
if exist "%GIT_DIR%git-bash.exe" set "GIT_BASH=%GIT_DIR%git-bash.exe"
if "%GIT_BASH%"=="" if exist "%GIT_DIR%..\git-bash.exe" set "GIT_BASH=%GIT_DIR%..\git-bash.exe"
if "%GIT_BASH%"=="" if exist "%GIT_DIR%..\..\git-bash.exe" set "GIT_BASH=%GIT_DIR%..\..\git-bash.exe"
if "%GIT_BASH%"=="" goto :check_shell

set "GITQUAY_LAUNCH_EXE=%GIT_BASH%"
where powershell.exe >nul 2>&1
if errorlevel 1 goto :launch_git_bash_start
powershell.exe -NoLogo -NoProfile -NonInteractive -Command "$ErrorActionPreference='Stop'; Start-Process -FilePath $env:GITQUAY_LAUNCH_EXE -ArgumentList @('\"--cd=' + $env:TARGET_DIR + '\"') -WorkingDirectory $env:TARGET_DIR"
exit /b %ERRORLEVEL%

:launch_git_bash_start
start "" "%GIT_BASH%" --cd="%TARGET_DIR%"
exit /b %ERRORLEVEL%

:check_shell
where pwsh.exe >nul 2>&1
if not errorlevel 1 goto :launch_pwsh
where powershell.exe >nul 2>&1
if not errorlevel 1 goto :launch_powershell
goto :launch_cmd

:launch_pwsh
where powershell.exe >nul 2>&1
if errorlevel 1 goto :launch_pwsh_start
powershell.exe -NoLogo -NoProfile -NonInteractive -Command "$ErrorActionPreference='Stop'; Start-Process -FilePath 'pwsh.exe' -ArgumentList @('-NoExit') -WorkingDirectory $env:TARGET_DIR"
exit /b %ERRORLEVEL%

:launch_pwsh_start
start "" /D "%TARGET_DIR%" pwsh.exe -NoExit
exit /b %ERRORLEVEL%

:launch_powershell
powershell.exe -NoLogo -NoProfile -NonInteractive -Command "$ErrorActionPreference='Stop'; Start-Process -FilePath 'powershell.exe' -ArgumentList @('-NoExit') -WorkingDirectory $env:TARGET_DIR"
exit /b %ERRORLEVEL%

:launch_cmd
where powershell.exe >nul 2>&1
if errorlevel 1 goto :launch_cmd_start
powershell.exe -NoLogo -NoProfile -NonInteractive -Command "$ErrorActionPreference='Stop'; Start-Process -FilePath 'cmd.exe' -ArgumentList @('/K') -WorkingDirectory $env:TARGET_DIR"
exit /b %ERRORLEVEL%

:launch_cmd_start
start "" /D "%TARGET_DIR%" cmd.exe /K
exit /b %ERRORLEVEL%
