# Packs the built notetaker.exe as an MSIX for the Microsoft Store.
# Run "cargo tauri build" first. The package is unsigned on purpose: Microsoft
# signs it when it is published in the Store.
#
# The identity comes from Partner Center (Product identity page). Without it the
# package gets a test identity, which the Store refuses.
param(
  [string]$Name = $env:STORE_PACKAGE_NAME,
  [string]$Publisher = $env:STORE_PUBLISHER,
  [string]$PublisherName = $env:STORE_PUBLISHER_NAME,
  [string]$DisplayName = $env:STORE_DISPLAY_NAME,
  [string]$OutDir = "$PSScriptRoot/../target/release/bundle/msix"
)
$ErrorActionPreference = "Stop"

if (-not $Name) { $Name = "Notetaker.Test" }
if (-not $Publisher) { $Publisher = "CN=Notetaker Test" }
if (-not $PublisherName) { $PublisherName = "Notetaker Test" }
# The name reserved in Partner Center; the Store refuses any other.
if (-not $DisplayName) { $DisplayName = "Notetakers 0.4.0" }

$root = (Resolve-Path "$PSScriptRoot/..").Path
# The Store wants four numbers and keeps the last one for itself (always 0).
$version = (Get-Content "$root/tauri.conf.json" -Raw | ConvertFrom-Json).version + ".0"

$stage = Join-Path ([IO.Path]::GetTempPath()) "notetaker-msix"
Remove-Item $stage -Recurse -Force -ErrorAction SilentlyContinue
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
