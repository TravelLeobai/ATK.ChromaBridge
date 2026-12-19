@echo off
setlocal
cd /d "%~dp0"
set "B=E:\atk-pico\build"
set "D=..\..\drivers\ATK.VirtualLampArray\driver"
call E:\VSBuildTools\VC\Auxiliary\Build\vcvars64.bat || exit /b 1
cl /nologo /I"%D%" test.c lamp.c "%D%\AtkLampProtocol.c" /Fo%B%\ /Fe%B%\test.exe || exit /b 1
python -B check.py %B%
