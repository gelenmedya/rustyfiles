# Run after both builds, before signing. Keep the x64 package as it was.
param([Parameter(Mandatory)][string]$ArmDir, [Parameter(Mandatory)][string]$X64Dir)
$ErrorActionPreference = 'Stop'
$arm = Get-Item "$ArmDir/rustyfiles_dialog.dll"
$x64 = Get-Item "$X64Dir/rustyfiles_dialog.dll"
$version = $arm.VersionInfo.ProductVersion
if ($version -ne $x64.VersionInfo.ProductVersion -or $version -notmatch '^(\d+)\.(\d+)\.(\d+)[-+a-zA-Z0-9.]*$') {
    throw 'Expected two dialog DLLs of the same version'
}
$numbers = "$($Matches[1]),$($Matches[2]),$($Matches[3]),0"
$vs = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.ARM64 -property installationPath
if (!$vs) { throw 'Install the Visual Studio ARM64 C++ build tools' }
$src = (Resolve-Path "$PSScriptRoot/../crates/rf-dialog/arm64x.c").Path

$build = [IO.Directory]::CreateTempSubdirectory()
Push-Location $build
try {
    # Give the bridge the same product and version as the DLLs SignPath checks.
    @"
1 VERSIONINFO
FILEVERSION $numbers
PRODUCTVERSION $numbers
FILETYPE 2
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "Gelen Medya"
      VALUE "FileDescription", "rustyfiles Open and Save dialogs"
      VALUE "ProductName", "rustyfiles"
      VALUE "FileVersion", "$version"
      VALUE "ProductVersion", "$version"
      VALUE "OriginalFilename", "rustyfiles_dialog.dll"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x0409, 0x04B0
  END
END
"@ | Set-Content dialog.rc -Encoding ascii
    Copy-Item $src dialog.c
    @'
@echo off
call "%~1\Common7\Tools\VsDevCmd.bat" -no_logo -arch=arm64 -host_arch=x64 || exit /b 1
rc /nologo dialog.rc || exit /b 1
cl /nologo /c /O1 /W3 /Zl dialog.c /Foarm.obj || exit /b 1
cl /nologo /c /O1 /W3 /Zl /arm64EC dialog.c /Foec.obj || exit /b 1
link /nologo /dll /noentry /machine:arm64x /out:bridge.dll arm.obj ec.obj kernel32.lib dialog.res
'@ | Set-Content build.cmd -Encoding ascii
    & .\build.cmd $vs
    if ($LASTEXITCODE) { throw 'Could not build the Arm64X dialog DLL' }
    Copy-Item $arm.FullName (Join-Path $arm.DirectoryName 'rustyfiles_dialog_arm64.dll')
    Copy-Item $x64.FullName (Join-Path $arm.DirectoryName 'rustyfiles_dialog_x64.dll')
    Copy-Item bridge.dll $arm.FullName -Force
} finally {
    Pop-Location
    $build.Delete($true)
}
