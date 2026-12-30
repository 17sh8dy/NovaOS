<#
.SYNOPSIS
  Signs NovaBoot on this Windows PC and lays out a Secure Boot stick in
  build\secureboot-esp (the same layout as make-stick.sh on Linux).

.DESCRIPTION
  EFI\BOOT\BOOTX64.EFI   shim, signed by Microsoft (Ubuntu's shim-signed package)
  EFI\BOOT\mmx64.efi     MokManager (signed by Canonical; shim trusts it)
  EFI\BOOT\grubx64.efi   NovaBoot, signed with the key from make-key.ps1
  NOVA\KERNEL.ELF        the kernel
  nova-mok.der           our public certificate, to enrol from the stick

  Build first (for a real PC: tools\build.ps1 -NoDisks -Safe 30). shim and
  MokManager are taken from the layout that is already there and must be exactly
  the files named below. The old layout is only replaced once the new one is
  complete. No USB drive is touched. Check the result with
  python tools\secureboot\qemu_test.py.

  Needs signtool (Windows SDK). The signature carries no timestamp, so nothing
  is sent anywhere; shim ignores dates.
#>
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$esp = Join-Path $root 'build\esp'
$out = Join-Path $root 'build\secureboot-esp'
$new = Join-Path $root 'build\secureboot-esp.new'
$subject = 'CN=Nova OS Machine Owner Key (TPM)'

# From Ubuntu's shim-signed 1.58. After taking newer ones, change these.
$fixed = [ordered]@{
    'EFI\BOOT\BOOTX64.EFI' = '6FE6E1BCBE6CF6BAEC8E056D40361CA1AA715CC04DDCC2855351DE060B84350B'
    'EFI\BOOT\mmx64.efi'   = 'D2FA8E52FDDC99DAD94A0009FEE23CB2478C28373B777D50B2F784EB4E96F88E'
}

$cert = @(Get-ChildItem Cert:\CurrentUser\My | Where-Object { $_.Subject -eq $subject -and $_.HasPrivateKey })
if ($cert.Count -ne 1) { throw "Expected one signing key, found $($cert.Count): run tools\secureboot\make-key.ps1 first" }
$cert = $cert[0]
$signtool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" -ErrorAction SilentlyContinue |
    Sort-Object { [version]$_.Directory.Parent.Name } | Select-Object -Last 1
if (-not $signtool) { throw 'signtool is missing: install the Windows SDK' }

if (Test-Path $new) { Remove-Item -Recurse -Force $new }
New-Item -ItemType Directory -Force -Path (Join-Path $new 'EFI\BOOT'), (Join-Path $new 'NOVA') | Out-Null

foreach ($name in $fixed.Keys) {
    $file = Join-Path $out $name
    if (-not (Test-Path $file)) { throw "$file is missing (it comes from Ubuntu's shim-signed package)" }
    if ((Get-FileHash $file).Hash -ne $fixed[$name]) { throw "$file is not the expected file; not using it" }
    Copy-Item $file (Join-Path $new $name)
}

$boot = Join-Path $new 'EFI\BOOT\grubx64.efi'
Copy-Item (Join-Path $esp 'EFI\BOOT\BOOTX64.EFI') $boot
& $signtool.FullName sign /q /fd SHA256 /s My /sha1 $cert.Thumbprint $boot
if ($LASTEXITCODE -ne 0) { throw 'Signing failed' }
$signature = Get-AuthenticodeSignature $boot
if ($signature.SignerCertificate.Thumbprint -ne $cert.Thumbprint -or $signature.Status -in 'HashMismatch', 'NotSigned') {
    throw "The signature on NovaBoot is not right: $($signature.Status)"
}
Copy-Item (Join-Path $esp 'NOVA\KERNEL.ELF') (Join-Path $new 'NOVA\KERNEL.ELF')
[IO.File]::WriteAllBytes((Join-Path $new 'nova-mok.der'), $cert.RawData)

Remove-Item -Recurse -Force $out
Rename-Item $new (Split-Path -Leaf $out)

Write-Host "Secure Boot stick layout ready in $out, signed with $($cert.Thumbprint)"
Get-ChildItem $out -Recurse -File | ForEach-Object {
    '{0}  {1}' -f (Get-FileHash $_.FullName).Hash.Substring(0, 12).ToLower(), $_.FullName.Substring($out.Length + 1)
}
Write-Host 'A PC that has not seen this key yet: MokManager, Enroll key from disk, nova-mok.der.'
