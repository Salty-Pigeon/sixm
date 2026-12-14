# Draws the GameRoo Launcher's icon: a flat yellow square with a black,
# condensed "GR" (Bahnschrift, as the window's wordmark), square corners.
# Writes gameroo.ico (16 to 256 px; each size drawn at its own size, 256 as
# PNG, the rest as 32-bit bitmaps) and gameroo-256.png beside this script.
# Needs Windows (System.Drawing and the Bahnschrift font Windows ships).
#
#   apps/sixm-launcher/assets/make_icon.ps1 [-Out <folder>]
[CmdletBinding()]
param([string]$Out = $PSScriptRoot)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

# The launcher's accent (gui.rs ACCENT) and near-black (ON_ACCENT).
$yellow = [Drawing.Color]::FromArgb(255, 0xff, 0xcb, 0x1f)
$black = [Drawing.Color]::FromArgb(255, 0x0b, 0x0b, 0x0c)
$family = 'Bahnschrift SemiBold Condensed'
if (-not ((New-Object Drawing.Text.InstalledFontCollection).Families | Where-Object Name -eq $family)) {
    throw "The font '$family' is missing (Windows 10 and later ship it)."
}
$sizes = 16, 20, 24, 32, 40, 48, 64, 96, 128, 256

function New-Icon([int]$size) {
    $bmp = New-Object Drawing.Bitmap $size, $size, ([Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.PixelOffsetMode = [Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.Clear($yellow)
    # The letters as outlines, fitted to a box: wider and more spaced at the
    # smallest sizes, so 16 px still reads as two letters.
    # Winding: a variable font's outlines overlap, and must not cut holes.
    $font = New-Object Drawing.FontFamily $family
    $letter = {
        param([string]$c)
        $p = New-Object Drawing.Drawing2D.GraphicsPath ([Drawing.Drawing2D.FillMode]::Winding)
        $p.AddString($c, $font, [int][Drawing.FontStyle]::Bold, 100.0, (New-Object Drawing.PointF 0, 0), [Drawing.StringFormat]::GenericTypographic)
        $p
    }
    $path = & $letter 'G'
    $r = & $letter 'R'
    $gap = if ($size -le 20) { 16 } elseif ($size -le 32) { 11 } else { 8 }
    $shift = New-Object Drawing.Drawing2D.Matrix
    $shift.Translate($path.GetBounds().Right + $gap - $r.GetBounds().X, 0)
    $r.Transform($shift)
    $path.AddPath($r, $false)
    $b = $path.GetBounds()
    $wide = if ($size -le 20) { 0.82 } elseif ($size -le 32) { 0.76 } else { 0.70 }
    # Whole pixels at small sizes, so the strokes land on the grid.
    $boxW = [Math]::Round($size * $wide)
    $scale = $boxW / $b.Width
    $boxH = $b.Height * $scale
    if ($size -le 32) { $boxH = [Math]::Round($boxH) }
    $sy = $boxH / $b.Height
    $x = [Math]::Round(($size - $boxW) / 2)
    $y = [Math]::Round(($size - $boxH) / 2)
    $m = New-Object Drawing.Drawing2D.Matrix
    $m.Translate($x, $y)
    $m.Scale($scale, $sy)
    $m.Translate(-$b.X, -$b.Y)
    $path.Transform($m)
    $brush = New-Object Drawing.SolidBrush $black
    $g.FillPath($brush, $path)
    $brush.Dispose(); $path.Dispose(); $r.Dispose(); $g.Dispose()

    $bmp
}

function Get-Png([Drawing.Bitmap]$bmp) {
    $ms = New-Object IO.MemoryStream
    $bmp.Save($ms, [Drawing.Imaging.ImageFormat]::Png)
    , $ms.ToArray()
}

# A 32-bit BGRA bitmap as an icon entry: the header, the rows bottom-up, and
# an all-clear AND mask (the alpha channel decides).
function Get-Dib([Drawing.Bitmap]$bmp) {
    $s = $bmp.Width
    $ms = New-Object IO.MemoryStream
    $w = New-Object IO.BinaryWriter $ms
    $w.Write([int]40); $w.Write([int]$s); $w.Write([int]($s * 2)); $w.Write([int16]1); $w.Write([int16]32)
    $w.Write([int]0); $w.Write([int]0); $w.Write([int]0); $w.Write([int]0); $w.Write([int]0); $w.Write([int]0)
    for ($row = $s - 1; $row -ge 0; $row--) {
        for ($col = 0; $col -lt $s; $col++) {
            $c = $bmp.GetPixel($col, $row)
            $w.Write([byte]$c.B); $w.Write([byte]$c.G); $w.Write([byte]$c.R); $w.Write([byte]$c.A)
        }
    }
    $maskRow = [int]([Math]::Ceiling($s / 32.0) * 4)
    $w.Write((New-Object byte[] ($maskRow * $s)))
    $w.Flush()
    , $ms.ToArray()
}

$images = foreach ($size in $sizes) {
    $bmp = New-Icon $size
    $data = if ($size -ge 256) { Get-Png $bmp } else { Get-Dib $bmp }
    if ($size -eq 256) { $bmp.Save((Join-Path $Out 'gameroo-256.png'), [Drawing.Imaging.ImageFormat]::Png) }
    if ($size -eq 32) { $bmp.Save((Join-Path $Out 'gameroo-32.png'), [Drawing.Imaging.ImageFormat]::Png) }
    $bmp.Dispose()
    [pscustomobject]@{ Size = $size; Data = $data }
}

$ms = New-Object IO.MemoryStream
$w = New-Object IO.BinaryWriter $ms
$w.Write([int16]0); $w.Write([int16]1); $w.Write([int16]$images.Count)
$offset = 6 + 16 * $images.Count
foreach ($i in $images) {
    $dim = if ($i.Size -ge 256) { 0 } else { $i.Size }
    $w.Write([byte]$dim); $w.Write([byte]$dim); $w.Write([byte]0); $w.Write([byte]0)
    $w.Write([int16]1); $w.Write([int16]32); $w.Write([int]$i.Data.Length); $w.Write([int]$offset)
    $offset += $i.Data.Length
}
foreach ($i in $images) { $w.Write([byte[]]$i.Data) }
$w.Flush()
[IO.File]::WriteAllBytes((Join-Path $Out 'gameroo.ico'), $ms.ToArray())
Write-Output (Join-Path $Out 'gameroo.ico')
