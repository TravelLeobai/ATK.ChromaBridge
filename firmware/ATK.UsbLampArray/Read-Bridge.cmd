@echo off
setlocal
set "PYTHONPATH=E:\atk-pico\py"
python -B "%~dp0probe.py" --seconds 30
echo Probe exit code %errorlevel%
pause
