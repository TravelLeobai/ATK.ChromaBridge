# ATK.ChromaBridge -- shared helpers for install.ps1 / uninstall.ps1.
# Dot-source this file; it defines no side effects of its own.
#
# Written for Windows PowerShell 5.1 as well as PowerShell 7: no ternary
# operators, no null-coalescing, no Get-PnpDeviceProperty assumptions.

$script:AtkHardwareId   = 'ROOT\ATKChromaLampArray'
$script:AtkInfName      = 'ATK.VirtualLampArray.inf'
$script:AtkSysName      = 'ATK.VirtualLampArray.sys'
$script:AtkServiceName  = 'ATKVLamp'
$script:AtkDeviceName   = 'ATK FUZZY63 V2 — Chroma Bridge'
$script:AtkInterfaceId  = '{8E7A1B4C-3D2F-4A5B-9C61-7F0D2E5A9B31}'
$script:AtkContainerId  = '{F3A2C7D1-5B84-4E96-8C27-6D1F9A3B5E02}'

function Test-AtkAdministrator {
    $identity  = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = New-Object Security.Principal.WindowsPrincipal($identity)
    return $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

function Assert-AtkAdministrator {
    if (-not (Test-AtkAdministrator)) {
        throw 'This script must run from an elevated PowerShell (Run as administrator).'
    }
}

function Resolve-AtkInfPath {
    param([string]$Explicit)

    if ($Explicit) {
        if (-not (Test-Path -LiteralPath $Explicit)) {
            throw "INF not found: $Explicit"
        }
        return (Resolve-Path -LiteralPath $Explicit).Path
    }

    $guess = Join-Path (Split-Path -Parent $PSScriptRoot) ('driver\' + $script:AtkInfName)
    if (Test-Path -LiteralPath $guess) {
        return (Resolve-Path -LiteralPath $guess).Path
    }
    throw "Cannot find $($script:AtkInfName). Pass -InfPath explicitly."
}

# devcon is the only supported way to create a root-enumerated devnode from a
# script; pnputil can stage and delete driver packages but cannot create one.
function Resolve-AtkDevcon {
    param([string]$Explicit)

    $candidates = New-Object System.Collections.Generic.List[string]
    if ($Explicit) { $candidates.Add($Explicit) }
    $candidates.Add((Join-Path $PSScriptRoot 'devcon.exe'))

    $kitRoots = @()
    if (${env:ProgramFiles(x86)}) { $kitRoots += (Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\Tools') }
    if ($env:ProgramFiles)        { $kitRoots += (Join-Path $env:ProgramFiles 'Windows Kits\10\Tools') }
    # An EWDK usually mounts as its own drive with a Tools folder inside.
    foreach ($drive in (Get-PSDrive -PSProvider FileSystem -ErrorAction SilentlyContinue)) {
        if ($drive.Root) {
            $kitRoots += (Join-Path $drive.Root 'Program Files\Windows Kits\10\Tools')
        }
    }
    foreach ($root in $kitRoots) {
        if (Test-Path -LiteralPath $root) {
            Get-ChildItem -LiteralPath $root -Recurse -Filter 'devcon.exe' -ErrorAction SilentlyContinue |
                Sort-Object -Property FullName -Descending |
                Select-Object -First 3 |
                ForEach-Object { $candidates.Add($_.FullName) }
        }
    }

    $onPath = Get-Command 'devcon.exe' -ErrorAction SilentlyContinue
    if ($onPath) { $candidates.Add($onPath.Source) }

    foreach ($candidate in $candidates) {
        if ($candidate -and (Test-Path -LiteralPath $candidate)) {
            return (Resolve-Path -LiteralPath $candidate).Path
        }
    }
    return $null
}

# Every device instance of ours, present or not.  Non-present instances matter:
# they are the ones that leave residue behind after a bad uninstall.
function Get-AtkInstances {
    $pattern = $script:AtkHardwareId + '\*'
    return @(Get-PnpDevice -ErrorAction SilentlyContinue |
        Where-Object { $_.InstanceId -like $pattern })
}

function Get-AtkHidChildren {
    param([string[]]$ParentInstanceIds)

    $children = @()
    foreach ($device in (Get-PnpDevice -Class HIDClass -ErrorAction SilentlyContinue)) {
        $parent = $null
        try {
            $parent = (Get-PnpDeviceProperty -InstanceId $device.InstanceId `
                        -KeyName 'DEVPKEY_Device_Parent' -ErrorAction Stop).Data
        } catch {
            $parent = $null
        }
        if ($parent -and ($ParentInstanceIds -contains $parent)) {
            $children += $device
        }
    }
    return $children
}

# The oemNN.inf name the package was published under, or $null.
function Get-AtkPublishedDriverName {
    try {
        $drivers = Get-WindowsDriver -Online -All -ErrorAction Stop
        foreach ($driver in $drivers) {
            if ($driver.OriginalFileName -and
                ($driver.OriginalFileName -like ('*' + $script:AtkInfName))) {
                return $driver.Driver
            }
        }
        return $null
    } catch {
        # DISM unavailable: fall back to the pnputil listing, which is text.
        $text  = & pnputil.exe /enum-drivers 2>$null
        $name  = $null
        foreach ($line in $text) {
            if ($line -match 'Published Name\s*:\s*(oem\d+\.inf)') { $name = $Matches[1] }
            if ($line -match [regex]::Escape($script:AtkInfName)) {
                if ($name) { return $name }
            }
        }
        return $null
    }
}

function Write-AtkStep {
    param([string]$Message)
    Write-Host ('==> ' + $Message) -ForegroundColor Cyan
}

function Write-AtkWarn {
    param([string]$Message)
    Write-Host ('[!] ' + $Message) -ForegroundColor Yellow
}

function Write-AtkOk {
    param([string]$Message)
    Write-Host ('[+] ' + $Message) -ForegroundColor Green
}
