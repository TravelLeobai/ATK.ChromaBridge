@echo off
REM Build ATK.VirtualLampArray from the EWDK.
REM
REM Traps learned the hard way:
REM   * "%VAR%\rest" with VAR ending in a backslash makes cmd treat the closing
REM     quote as escaped and splits the path. VS / KITS therefore carry no
REM     trailing backslash, and joins use %VS%\...
REM   * VCTargetsPath and WDKContentRoot ARE concatenated with subpaths by the
REM     property sheets, so those two must end in a backslash. Passing them via
REM     /p:"...\" loses the quote, so they go in as environment variables only.
REM   * SetupBuildEnv.cmd exits early when WindowsSystemKit is defined and
REM     vsdevcmd.bat fails inside this image, so the environment is built here.

set "EWDK=F:\"
set "VS=%EWDK%Program Files\Microsoft Visual Studio\2022\BuildTools"
set "KITS=%EWDK%Program Files\Windows Kits\10"
set "MSVC_VER=14.44.35207"
set "LOG=E:\Documents\deepseek-harness\default-workspace\_atkbuild\ewdk-build.log"
set "PROJ=E:\Documents\deepseek-harness\default-workspace\ATK.ChromaBridge\drivers\ATK.VirtualLampArray\driver\ATK.VirtualLampArray.vcxproj"

set "WindowsSystemKit="
set "EnterpriseWDK=True"
set "DisableRegistryUse=True"
set "WindowsTargetPlatformVersion=10.0.26100.0"

set "WDKContentRoot=%KITS%\"
set "WindowsSdkDir=%KITS%\"
set "VCTargetsPath=%VS%\MSBuild\Microsoft\VC\v170\"
set "PATH=%VS%\VC\Tools\MSVC\%MSVC_VER%\bin\Hostx64\x64;%KITS%\bin\10.0.26100.0\x64;%PATH%"
set "INCLUDE=%VS%\VC\Tools\MSVC\%MSVC_VER%\include;%KITS%\Include\10.0.26100.0\km;%KITS%\Include\10.0.26100.0\shared;%KITS%\Include\10.0.26100.0\ucrt;%KITS%\Include\10.0.26100.0\um"
set "LIB=%VS%\VC\Tools\MSVC\%MSVC_VER%\lib\x64;%KITS%\Lib\10.0.26100.0\km\x64;%KITS%\Lib\10.0.26100.0\ucrt\x64;%KITS%\Lib\10.0.26100.0\um\x64"

echo ==== build ==== > "%LOG%"
"%VS%\MSBuild\Current\Bin\amd64\MSBuild.exe" "%PROJ%" /p:Configuration=Debug /p:Platform=x64 /p:WindowsTargetPlatformVersion=10.0.26100.0 /p:SpectreMitigation=false /p:EnableTestSign=false /p:SignMode=Off /p:VCToolsVersion=%MSVC_VER% /p:VCToolsInstallDir="%VS%\VC\Tools\MSVC\%MSVC_VER%" /v:m /nologo >> "%LOG%" 2>&1
echo EXIT=%ERRORLEVEL% >> "%LOG%"


