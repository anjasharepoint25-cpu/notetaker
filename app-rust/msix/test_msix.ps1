# Installs a copy of the Store package signed with a throwaway certificate,
# starts the app, checks that it answers, and removes it all again.
# Needs an administrator window; meant for the build workflow.
$ErrorActionPreference = "Stop"
$msix = Get-ChildItem "$PSScriptRoot/../target/release/bundle/msix/*.msix" | Select-Object -First 1
$copy = Join-Path ([IO.Path]::GetTempPath()) "notetaker-test.msix"
Copy-Item $msix.FullName $copy -Force

Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [IO.Compression.ZipFile]::OpenRead($copy)
$reader = New-Object IO.StreamReader $zip.GetEntry("AppxManifest.xml").Open()
$identity = ([xml]$reader.ReadToEnd()).Package.Identity
$reader.Dispose(); $zip.Dispose()

$cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject $identity.Publisher -CertStoreLocation Cert:\CurrentUser\My
$cer = Join-Path ([IO.Path]::GetTempPath()) "notetaker-test.cer"
Export-Certificate -Cert $cert -FilePath $cer | Out-Null
$trusted = Import-Certificate -FilePath $cer -CertStoreLocation Cert:\LocalMachine\TrustedPeople
$package = $null
try {
  $signtool = Get-ChildItem "${env:ProgramFiles(x86)}/Windows Kits/10/bin/*/x64/signtool.exe" |
    Sort-Object { [version]$_.Directory.Parent.Name } | Select-Object -Last 1
  & $signtool.FullName sign /fd SHA256 /sha1 $cert.Thumbprint $copy
  if ($LASTEXITCODE -ne 0) { throw "signtool failed" }

  Add-AppxPackage $copy
  $package = Get-AppxPackage -Name $identity.Name
  if (-not $package) { throw "The package did not install" }
  Start-Process "shell:AppsFolder\$($package.PackageFamilyName)!Notetaker"

  $ok = $false
  foreach ($try in 1..30) {
    Start-Sleep 2
    try { $ok = (Invoke-WebRequest "http://127.0.0.1:8777/" -UseBasicParsing -TimeoutSec 5).StatusCode -eq 200 } catch { }
    if ($ok) { break }
  }
  if (-not $ok) { throw "The installed app did not answer within a minute" }
  $process = Get-Process notetaker
  if ($process.Path -notlike "*WindowsApps*") { throw "Not running from the package: $($process.Path)" }
  Write-Host "Installed, started and answered: $($process.Path)"
} finally {
  Get-Process notetaker -ErrorAction SilentlyContinue | Stop-Process -Force
  if ($package) { Start-Sleep 2; Remove-AppxPackage $package.PackageFullName }
  Remove-Item "Cert:\LocalMachine\TrustedPeople\$($trusted.Thumbprint)", "Cert:\CurrentUser\My\$($cert.Thumbprint)"
}
