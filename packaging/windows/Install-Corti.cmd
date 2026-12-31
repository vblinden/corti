@echo off
setlocal
set "SRC=%~dp0"
set "DEST=%LOCALAPPDATA%\Programs\Corti"
if not exist "%DEST%" mkdir "%DEST%"
copy /Y "%SRC%corti.exe" "%DEST%\corti.exe" >nul
if exist "%SRC%Corti.ico" copy /Y "%SRC%Corti.ico" "%DEST%\Corti.ico" >nul
set "ICON=%DEST%\Corti.ico"
if not exist "%ICON%" set "ICON=%DEST%\corti.exe"
powershell -NoProfile -WindowStyle Hidden -Command "$ws = New-Object -ComObject WScript.Shell; $start = [Environment]::GetFolderPath('StartMenu'); $dir = Join-Path $start 'Programs'; if (-not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Path $dir | Out-Null }; $s = $ws.CreateShortcut((Join-Path $dir 'Corti.lnk')); $s.TargetPath = $env:DEST + '\corti.exe'; $s.WorkingDirectory = $env:DEST; $s.IconLocation = $env:ICON + ',0'; $s.Save()"
echo Corti was installed to %DEST%
echo A Start Menu shortcut named Corti was created.
