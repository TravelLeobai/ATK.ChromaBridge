#Requires -Version 5.1
param(
    [string]$VmName = "ATKLampLab25H2",
    [string]$IsoPath = "D:\ISO\Windows11_Client_x64_en-us_26300_9457.iso",
    [string]$VhdxPath = "D:\lab\ATKLampLab25H2\ATKLampLab25H2.vhdx",
    [string]$SwitchName = "Default Switch"
)

$ErrorActionPreference = "Stop"

$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw "Run this script from an elevated (Administrator) PowerShell."
}

if (-not (Test-Path $IsoPath)) {
    throw "ISO not found: $IsoPath"
}

$vmDir = Split-Path -Parent $VhdxPath
New-Item -ItemType Directory -Path $vmDir -Force | Out-Null

if (Get-VM -Name $VmName -ErrorAction SilentlyContinue) {
    Write-Host "VM $VmName already exists."
    exit 0
}

Write-Host "[1/6] Mounting ISO: $IsoPath"
$isoMount = Mount-DiskImage -ImagePath $IsoPath -PassThru
$isoDrive = ($isoMount | Get-Volume).DriveLetter + ":"

try {
    $wimPath = Join-Path $isoDrive "sources\install.wim"
    if (-not (Test-Path $wimPath)) {
        $wimPath = Join-Path $isoDrive "sources\install.esd"
    }
    if (-not (Test-Path $wimPath)) {
        throw "Could not find install.wim or install.esd in $isoDrive\sources"
    }

    $images = Get-WindowsImage -ImagePath $wimPath
    $pro = $images | Where-Object { $_.ImageName -eq "Windows 11 Pro" } | Select-Object -First 1
    if (-not $pro) { $pro = $images | Select-Object -First 1 }
    Write-Host "[2/6] Selected image index $($pro.ImageIndex): $($pro.ImageName)"

    if (Test-Path $VhdxPath) {
        Remove-Item $VhdxPath -Force
    }
    Write-Host "[3/6] Creating 64 GB dynamic VHDX: $VhdxPath"
    $vhd = New-VHD -Path $VhdxPath -SizeBytes 64GB -Dynamic
    $disk = Mount-VHD -Path $VhdxPath -PassThru | Get-Disk

    try {
        Initialize-Disk -Number $disk.Number -PartitionStyle GPT
        $efi = New-Partition -DiskNumber $disk.Number -Size 200MB -GptType "{c12a7328-f81f-11d2-ba4b-00a0c93ec93b}" -AssignDriveLetter
        Format-Volume -Partition $efi -FileSystem FAT32 -NewFileSystemLabel "System" -Confirm:$false | Out-Null

        $win = New-Partition -DiskNumber $disk.Number -UseMaximumSize -GptType "{ebd0a0a2-b9e5-4433-87c0-68b6b72699c7}" -AssignDriveLetter
        Format-Volume -Partition $win -FileSystem NTFS -NewFileSystemLabel "Windows" -Confirm:$false | Out-Null

        $efiDrive = "$($efi.DriveLetter):"
        $winDrive = "$($win.DriveLetter):"

        Write-Host "[4/6] Applying Windows image to $winDrive (this takes ~2 minutes)..."
        & dism.exe /Apply-Image /ImageFile:"$wimPath" /Index:$($pro.ImageIndex) /ApplyDir:"$winDrive\"
        if ($LASTEXITCODE -ne 0) { throw "dism /Apply-Image failed with $LASTEXITCODE" }

        Write-Host "[5/6] Writing UEFI boot files & Unattend.xml..."
        & bcdboot.exe "$winDrive\Windows" /s $efiDrive /f UEFI
        if ($LASTEXITCODE -ne 0) { throw "bcdboot failed with $LASTEXITCODE" }

        $pantherDir = "$winDrive\Windows\Panther"
        New-Item -ItemType Directory -Path $pantherDir -Force | Out-Null
        $unattend = @'
<?xml version="1.0" encoding="utf-8"?>
<unattend xmlns="urn:schemas-microsoft-com:unattend">
  <settings pass="specialize">
    <component name="Microsoft-Windows-Shell-Setup" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS" xmlns:wcm="http://schemas.microsoft.com/WMIConfig/2002/State">
      <ComputerName>ATKLampLab25H2</ComputerName>
    </component>
  </settings>
  <settings pass="oobeSystem">
    <component name="Microsoft-Windows-International-Core" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS">
      <InputLocale>en-US</InputLocale>
      <SystemLocale>en-US</SystemLocale>
      <UILanguage>en-US</UILanguage>
      <UserLocale>en-US</UserLocale>
    </component>
    <component name="Microsoft-Windows-Shell-Setup" processorArchitecture="amd64" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS" xmlns:wcm="http://schemas.microsoft.com/WMIConfig/2002/State">
      <OOBE>
        <HideEULAPage>true</HideEULAPage>
        <HideOEMRegistrationScreen>true</HideOEMRegistrationScreen>
        <HideOnlineAccountScreens>true</HideOnlineAccountScreens>
        <HideWirelessSetupInOOBE>true</HideWirelessSetupInOOBE>
        <ProtectYourPC>3</ProtectYourPC>
      </OOBE>
      <UserAccounts>
        <LocalAccounts>
          <LocalAccount wcm:action="add">
            <Password>
              <Value>Passw0rd!</Value>
              <PlainText>true</PlainText>
            </Password>
            <DisplayName>User</DisplayName>
            <Group>Administrators</Group>
            <Name>User</Name>
          </LocalAccount>
        </LocalAccounts>
      </UserAccounts>
      <AutoLogon>
        <Password>
          <Value>Passw0rd!</Value>
          <PlainText>true</PlainText>
        </Password>
        <Enabled>true</Enabled>
        <LogonCount>999</LogonCount>
        <Username>User</Username>
      </AutoLogon>
      <FirstLogonCommands>
        <SynchronousCommand wcm:action="add">
          <Order>1</Order>
          <CommandLine>powershell -NoProfile -ExecutionPolicy Bypass -Command "Get-NetConnectionProfile | Set-NetConnectionProfile -NetworkCategory Private; Enable-PSRemoting -Force; Set-Item WSMan:\localhost\Service\AllowUnencrypted -Value $true; bcdedit /set testsigning on; New-Item -Path C:\atk-lab -ItemType Directory -Force | Out-Null"</CommandLine>
          <Description>Configure WinRM and testsigning</Description>
        </SynchronousCommand>
      </FirstLogonCommands>
    </component>
  </settings>
</unattend>
'@
        $unattend | Out-File -FilePath "$pantherDir\Unattend.xml" -Encoding utf8 -Force
    }
    finally {
        Dismount-VHD -Path $VhdxPath -ErrorAction SilentlyContinue
    }
}
finally {
    Dismount-DiskImage -ImagePath $IsoPath -ErrorAction SilentlyContinue
}

Write-Host "[6/6] Creating Gen 2 VM $VmName (4 vCPU, 8 GB RAM, vTPM, Secure Boot Off)..."
New-VM -Name $VmName -MemoryStartupBytes 8GB -Generation 2 -VHDPath $VhdxPath -SwitchName $SwitchName | Out-Null
Set-VM -Name $VmName -ProcessorCount 4 -AutomaticCheckpointsEnabled $false
Set-VMFirmware -VMName $VmName -EnableSecureBoot Off
Set-VMKeyProtector -VMName $VmName -NewLocalKeyProtector
Enable-VMTPM -VMName $VmName
Start-VM -Name $VmName
Write-Host "VM $VmName created and started!"
