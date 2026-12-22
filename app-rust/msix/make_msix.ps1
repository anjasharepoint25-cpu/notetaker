# Packs the built notetaker.exe as an MSIX for the Microsoft Store.
# Run "cargo tauri build" first. The package is unsigned on purpose: Microsoft
# signs it when it is published in the Store.
#
# The identity below comes from Partner Center (Product identity page). It is not
# secret: it is readable in every published package. The Store refuses any other.
param(
  [string]$Name = "Anja.Notetakers0.4.0",
  [string]$Publisher = "CN=EAAB1917-EBB8-4ECD-AA56-10E611391231",
  [string]$PublisherName = "Anja",
  [string]$DisplayName = "Notetakers 0.4.0",
  [string]$OutDir = "$PSScriptRoot/../target/release/bundle/msix"
)
$ErrorActionPreference = "Stop"

$root = (Resolve-Path "$PSScriptRoot/..").Path
# The Store wants four numbers, doesn't accept 0 as the first, and keeps the last
# one for itself (always 0). So app version 0.4.0 becomes package version 1.4.0.0.
$app = [version](Get-Content "$root/tauri.conf.json" -Raw | ConvertFrom-Json).version
$version = "$($app.Major + 1).$($app.Minor).$($app.Build).0"

$stage = Join-Path ([IO.Path]::GetTempPath()) "notetaker-msix"
Remove-Item $stage -Recurse -Force -ErrorAction SilentlyContinue
Remove-Item "$OutDir/*.msix" -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force "$stage/Assets", $OutDir | Out-Null
Copy-Item "$root/target/release/notetaker.exe" $stage

Add-Type -AssemblyName System.Drawing
$icon = [Drawing.Image]::FromFile("$root/icons/icon.png")
foreach ($logo in @(@("StoreLogo", 50), @("Square44x44Logo", 44), @("Square150x150Logo", 150))) {
  $size = $logo[1]
  $bitmap = New-Object Drawing.Bitmap $size, $size
  $canvas = [Drawing.Graphics]::FromImage($bitmap)
  $canvas.InterpolationMode = "HighQualityBicubic"
  $canvas.DrawImage($icon, 0, 0, $size, $size)
  $bitmap.Save("$stage/Assets/$($logo[0]).png", [Drawing.Imaging.ImageFormat]::Png)
  $canvas.Dispose(); $bitmap.Dispose()
}
$icon.Dispose()

$manifest = Get-Content "$PSScriptRoot/AppxManifest.xml" -Raw
$values = @{ NAME = $Name; PUBLISHER = $Publisher; PUBLISHER_NAME = $PublisherName; DISPLAY_NAME = $DisplayName; VERSION = $version }
foreach ($key in $values.Keys) {
  $manifest = $manifest.Replace("@$key@", [Security.SecurityElement]::Escape($values[$key]))
}
[IO.File]::WriteAllText("$stage/AppxManifest.xml", $manifest)

$makeappx = Get-ChildItem "${env:ProgramFiles(x86)}/Windows Kits/10/bin/*/x64/makeappx.exe" |
  Sort-Object { [version]$_.Directory.Parent.Name } | Select-Object -Last 1
if (-not $makeappx) { throw "makeappx.exe not found: install the Windows SDK" }
$out = Join-Path $OutDir "Notetaker_$($version)_x64.msix"
& $makeappx.FullName pack /d $stage /p $out /o
if ($LASTEXITCODE -ne 0) { throw "makeappx failed" }
Write-Host "Made $out for $Name ($Publisher)"
