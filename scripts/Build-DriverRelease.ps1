#requires -Version 7.2
param(
  [string]$Ewdk = 'F:\',
  [string]$OutRoot = (Join-Path $PSScriptRoot '..\..\_atkbuild')
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$builder = Join-Path $repo 'drivers\ATK.VirtualLampArray\build-with-ewdk.cmd'
$out = (New-Item -ItemType Directory -Force (Join-Path $OutRoot 'pkg-release')).FullName
$log = Join-Path $OutRoot 'ewdk-release.log'
$src = Get-Content $builder -Raw
$rel = $src.Replace('ewdk-build.log','ewdk-release.log').Replace('/p:Configuration=Debug','/p:Configuration=Release')
$cmd = Join-Path $OutRoot 'build-release.cmd'
Set-Content $cmd -Value $rel -Encoding ASCII
Push-Location $OutRoot; try { cmd /c (Split-Path $cmd -Leaf) | Out-Null } finally { Pop-Location }
$relDir = Join-Path $repo 'drivers\ATK.VirtualLampArray\driver\bin\x64\Release'
Copy-Item (Join-Path $relDir 'ATK.VirtualLampArray.inf'), (Join-Path $relDir 'ATK.VirtualLampArray.sys') $out -Force
$inf2cat = Join-Path $Ewdk 'Program Files\Windows Kits\10\bin\10.0.26100.0\x86\Inf2Cat.exe'
& $inf2cat /driver:$out /os:10_X64 | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'Inf2Cat failed' }
$infverif = Join-Path $Ewdk 'Program Files\Windows Kits\10\Tools\10.0.26100.0\x64\infverif.exe'
& $infverif /w (Join-Path $out 'ATK.VirtualLampArray.inf') | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'InfVerif failed' }
@"
.OPTION EXPLICIT
.Set CabinetNameTemplate=ATK.VirtualLampArray-submission.cab
.Set DiskDirectory1=$out
.Set Cabinet=on
.Set Compress=on
ATK.VirtualLampArray.inf
ATK.VirtualLampArray.sys
atk.virtuallamparray.cat
"@ | Set-Content (Join-Path $out 'submission.ddf') -Encoding ASCII
Push-Location $out; try { makecab /f submission.ddf | Out-Null } finally { Pop-Location }
$files = Get-ChildItem $out -File | Where-Object { $_.Extension -in '.inf','.sys','.cat','.cab' -and $_.Name -ne 'setup.inf' } | Sort-Object Name
$files | ForEach-Object { '{0}  {1}' -f (Get-FileHash $_.FullName -Algorithm SHA256).Hash, $_.Name } |
  Set-Content (Join-Path $out 'SHA256SUMS.txt') -Encoding ASCII
Write-Host "submission package: $out"
