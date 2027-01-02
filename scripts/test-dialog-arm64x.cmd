@echo off
setlocal
if "%~2"=="" exit /b 1
set "bridge=%~f2\rustyfiles_dialog.dll"
if not exist "%bridge%" exit /b 1
set "work=%TEMP%\rf-dialog-test-%RANDOM%-%RANDOM%"
mkdir "%work%" || exit /b 1
pushd "%work%" || exit /b 1
for /f "usebackq tokens=*" %%V in (`"%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products * -property installationPath`) do set "VSROOT=%%V"
call "%VSROOT%\Common7\Tools\VsDevCmd.bat" -no_logo -arch=%1 -host_arch=x64 || exit /b 1
cl /nologo /MT /EHsc "%~dp0..\crates\rf-dialog\arm64x-test.cpp" ole32.lib uuid.lib /Fe:probe-%1.exe || exit /b 1
probe-%1.exe "%bridge%" || exit /b 1
if not exist fallback mkdir fallback
copy "%bridge%" fallback\ >nul || exit /b 1
probe-%1.exe "%cd%\fallback\rustyfiles_dialog.dll" windows || exit /b 1
popd
