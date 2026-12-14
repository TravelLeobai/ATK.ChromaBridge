$out = 'D:\lab\harden-acl2.txt'
"=== $(Get-Date -Format o) ===" | Out-File $out -Encoding UTF8
$path = 'D:\lab'
try {
    # Inherited grants cannot be removed while inheritance is on; break the
    # inheritance, drop the inheritable rules, then write explicit ones.
    $acl = Get-Acl $path
    $acl.SetAccessRuleProtection($true, $false)

    $me = New-Object System.Security.Principal.NTAccount('LEOBAI\黎翱白Leobai')
    $admins = New-Object System.Security.Principal.NTAccount('BUILTIN\Administrators')
    $system = New-Object System.Security.Principal.NTAccount('NT AUTHORITY\SYSTEM')

    foreach ($id in @($me, $admins, $system)) {
        $r = New-Object System.Security.AccessControl.FileSystemAccessRule(
            $id, 'FullControl', 'ContainerInherit,ObjectInherit', 'None', 'Allow')
        $acl.AddAccessRule($r)
    }

    Set-Acl -Path $path -AclObject $acl
    'inheritance broken, explicit rules written' | Out-File $out -Append -Encoding UTF8
    (Get-Acl $path).Access | ForEach-Object { "$($_.IdentityReference) $($_.FileSystemRights) $($_.AccessControlType)" } | Out-File $out -Append -Encoding UTF8
} catch {
    "EXCEPTION: $($_.Exception.Message)" | Out-File $out -Append -Encoding UTF8
}
'DONE' | Out-File $out -Append -Encoding UTF8
