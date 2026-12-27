# Builds the Microsoft Store package: store\Output\Lightly.msix (unsigned: the Store signs it).
# Needs the Windows SDK. Fill in identity.json first, from Partner Center > Product identity.
$ErrorActionPreference = 'Stop'
$store = $PSScriptRoot
$rust = Split-Path $store

function Assert-Exit($what) { if ($LASTEXITCODE -ne 0) { throw "$what failed (exit code $LASTEXITCODE)" } }

$sdk = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\10.*\x64\makeappx.exe" |
    Sort-Object { [version]$_.Directory.Parent.Name } | Select-Object -Last 1 -ExpandProperty DirectoryName
if (-not $sdk) { throw 'Windows SDK not found (makeappx.exe).' }

$id = Get-Content "$store\identity.json" -Raw -Encoding UTF8 | ConvertFrom-Json
if ("$($id.name) $($id.publisher) $($id.publisherDisplayName)" -match 'REPLACE') {
    Write-Warning 'identity.json still has placeholders: this package is only good for local tests, not for the Store.'
}

# The Store wants four numbers, the first not 0 and the last 0: app 0.4.0 becomes 1.4.0.0, app 1.0.0 becomes 2.0.0.0.
$app = [version]([regex]::Match((Get-Content "$rust\Cargo.toml" -Raw), '(?m)^version = "(\d+\.\d+\.\d+)"').Groups[1].Value)
$version = "$($app.Major + 1).$($app.Minor).$($app.Build).0"

Push-Location $rust
try { cargo build --release; Assert-Exit 'cargo build' } finally { Pop-Location }

$out = "$store\Output"
$layout = "$out\layout"
if (Test-Path $layout) { Remove-Item $layout -Recurse -Force }
New-Item -ItemType Directory -Force "$layout\Assets" | Out-Null
Copy-Item "$rust\target\release\lightly.exe" $layout

$xml = Get-Content "$store\AppxManifest.xml" -Raw -Encoding UTF8
$values = @{ NAME = $id.name; PUBLISHER = $id.publisher; PUBLISHER_DISPLAY_NAME = $id.publisherDisplayName; VERSION = $version }
foreach ($k in $values.Keys) { $xml = $xml.Replace("{{$k}}", [Security.SecurityElement]::Escape($values[$k])) }
[IO.File]::WriteAllText("$layout\AppxManifest.xml", $xml, (New-Object Text.UTF8Encoding $false))

# Icons, all drawn from docs\icon.png. $part = how much of the square the icon fills.
Add-Type -AssemblyName System.Drawing
$icon = [Drawing.Image]::FromFile("$(Split-Path $rust)\docs\icon.png")
function Save-Icon($name, [int]$size, [double]$part) {
    $bmp = New-Object Drawing.Bitmap $size, $size
    $g = [Drawing.Graphics]::FromImage($bmp)
    $g.InterpolationMode = 'HighQualityBicubic'
    $g.PixelOffsetMode = 'HighQuality'
    $w = [Math]::Round($size * $part)
    $at = [Math]::Floor(($size - $w) / 2)
    $g.DrawImage($icon, (New-Object Drawing.Rectangle $at, $at, $w, $w))
    $g.Dispose()
    $bmp.Save("$layout\Assets\$name.png", [Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
}
foreach ($scale in 100, 125, 150, 200, 400) {
    Save-Icon "StoreLogo.scale-$scale" ([Math]::Round(50 * $scale / 100)) 1
    Save-Icon "Square44x44Logo.scale-$scale" ([Math]::Round(44 * $scale / 100)) 1
    Save-Icon "Square150x150Logo.scale-$scale" ([Math]::Round(150 * $scale / 100)) 0.6
}
foreach ($size in 16, 20, 24, 32, 40, 48, 64, 256) {
    Save-Icon "Square44x44Logo.targetsize-$size" $size 1
    # Without these Windows puts the taskbar icon on a colored plate.
    Save-Icon "Square44x44Logo.targetsize-${size}_altform-unplated" $size 1
    Save-Icon "Square44x44Logo.targetsize-${size}_altform-lightunplated" $size 1
}
$icon.Dispose()

# resources.pri is the index that lets Windows pick the right icon size.
& "$sdk\makepri.exe" createconfig /cf "$out\priconfig.xml" /dq en-US /pv 10.0.0 /o | Out-Null; Assert-Exit 'makepri createconfig'
# One package for all sizes, instead of splitting them into resource packages.
$cfg = [xml](Get-Content "$out\priconfig.xml" -Raw)
$cfg.SelectNodes('//packaging') | ForEach-Object { [void]$_.ParentNode.RemoveChild($_) }
$cfg.Save("$out\priconfig.xml")
& "$sdk\makepri.exe" new /pr $layout /cf "$out\priconfig.xml" /mn "$layout\AppxManifest.xml" /of "$layout\resources.pri" /o | Out-Null; Assert-Exit 'makepri new'

& "$sdk\makeappx.exe" pack /d $layout /p "$out\Lightly.msix" /o | Out-Null; Assert-Exit 'makeappx pack'
"Built $out\Lightly.msix, version $version"
