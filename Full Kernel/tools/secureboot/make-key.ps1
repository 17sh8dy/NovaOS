<#
.SYNOPSIS
  Makes Nova's Machine Owner Key (MOK) inside this PC's security chip (TPM):
  the key NovaBoot is signed with, enrolled once per PC through shim's MokManager.

.DESCRIPTION
  The private key is made in the TPM and cannot be exported, so there is no key
  file to leak and no backup either: if the TPM is cleared or the motherboard
  replaced, run this again and enrol the new key. Programs running as this
  Windows user can ask the TPM to sign with it.

  The certificate (public) is in the user's personal certificate store. Nothing
  is added to the trusted roots: Windows itself does not trust this key.

  Run it in a normal terminal. Does nothing if the key exists.
#>
$ErrorActionPreference = 'Stop'
$subject = 'CN=Nova OS Machine Owner Key (TPM)'

$have = @(Get-ChildItem Cert:\CurrentUser\My | Where-Object Subject -eq $subject)
if ($have) {
    Write-Host "The key already exists: $($have[0].Thumbprint), valid until $($have[0].NotAfter.ToString('yyyy-MM-dd'))"
    return
}

$cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject $subject -FriendlyName 'Nova OS Secure Boot signing' `
    -Provider 'Microsoft Platform Crypto Provider' -KeyAlgorithm RSA -KeyLength 2048 -HashAlgorithm SHA256 `
    -KeyUsage DigitalSignature -KeyExportPolicy NonExportable -NotAfter (Get-Date).AddYears(10) `
    -CertStoreLocation Cert:\CurrentUser\My
Write-Host "Key made in the TPM: $($cert.Thumbprint), valid until $($cert.NotAfter.ToString('yyyy-MM-dd'))"
Write-Host 'Next: tools\secureboot\make-stick.ps1 signs NovaBoot with it.'
