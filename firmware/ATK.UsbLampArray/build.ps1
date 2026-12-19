param([string]$Tools='E:\atk-pico')
$ErrorActionPreference='Stop'
$env:PICO_SDK_PATH="$Tools\pico-sdk-2.2.0"
$env:PICO_TINYUSB_PATH="$Tools\tinyusb-0.18.0"
$env:PYTHONPATH="$Tools\py"
$env:Path="$Tools\bin;$Tools\py\cmake\data\bin;$Tools\py\bin;$env:Path"
cmake -S $PSScriptRoot -B "$Tools\build" -G Ninja -DCMAKE_BUILD_TYPE=Release "-DPICO_TINYUSB_PATH=$env:PICO_TINYUSB_PATH"
if($LASTEXITCODE){throw 'configure failed'}
cmake --build "$Tools\build" -j 6
if($LASTEXITCODE){throw 'compile failed'}
python "$PSScriptRoot\pack.py" "$Tools\build\atk_usb.bin"
if($LASTEXITCODE){throw 'UF2 failed'}
