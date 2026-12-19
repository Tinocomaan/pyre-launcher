# Procedural art generator for Pyre: hero banner + app icon.
# Run: powershell -ExecutionPolicy Bypass -File tools\gen-art.ps1
Add-Type -AssemblyName System.Drawing
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$assets = Join-Path $root 'assets'
New-Item -ItemType Directory -Force -Path $assets | Out-Null

function C([int]$r, [int]$g, [int]$b, [int]$a = 255) { [System.Drawing.Color]::FromArgb($a, $r, $g, $b) }

function New-FlamePath([single]$cx, [single]$baseY, [single]$h, [single]$w) {
    $p = New-Object System.Drawing.Drawing2D.GraphicsPath
    $p.StartFigure()
    $p.AddBezier(
        (New-Object System.Drawing.PointF($cx, $baseY)),
        (New-Object System.Drawing.PointF(($cx + 0.30 * $w), ($baseY - 0.03 * $h))),
        (New-Object System.Drawing.PointF(($cx + 0.46 * $w), ($baseY - 0.28 * $h))),
        (New-Object System.Drawing.PointF(($cx + 0.33 * $w), ($baseY - 0.52 * $h))))
    $p.AddBezier(
        (New-Object System.Drawing.PointF(($cx + 0.33 * $w), ($baseY - 0.52 * $h))),
        (New-Object System.Drawing.PointF(($cx + 0.24 * $w), ($baseY - 0.68 * $h))),
        (New-Object System.Drawing.PointF(($cx + 0.16 * $w), ($baseY - 0.80 * $h))),
        (New-Object System.Drawing.PointF(($cx + 0.10 * $w), ($baseY - 1.00 * $h))))
    $p.AddBezier(
        (New-Object System.Drawing.PointF(($cx + 0.10 * $w), ($baseY - 1.00 * $h))),
        (New-Object System.Drawing.PointF(($cx - 0.06 * $w), ($baseY - 0.82 * $h))),
        (New-Object System.Drawing.PointF(($cx - 0.30 * $w), ($baseY - 0.66 * $h))),
        (New-Object System.Drawing.PointF(($cx - 0.32 * $w), ($baseY - 0.40 * $h))))
    $p.AddBezier(
        (New-Object System.Drawing.PointF(($cx - 0.32 * $w), ($baseY - 0.40 * $h))),
        (New-Object System.Drawing.PointF(($cx - 0.34 * $w), ($baseY - 0.20 * $h))),
        (New-Object System.Drawing.PointF(($cx - 0.16 * $w), ($baseY - 0.02 * $h))),
        (New-Object System.Drawing.PointF($cx, $baseY)))
    $p.CloseFigure()
    return $p
}

function Fill-Flame($g, [single]$cx, [single]$baseY, [single]$h, [single]$w, [System.Drawing.Color]$center, [System.Drawing.Color]$outer, [single]$cyFrac = 0.34) {
    $path = New-FlamePath $cx $baseY $h $w
    $pgb = New-Object System.Drawing.Drawing2D.PathGradientBrush($path)
    $pgb.CenterPoint = New-Object System.Drawing.PointF($cx, ($baseY - $h * $cyFrac))
    $pgb.CenterColor = $center
    $arr = New-Object 'System.Drawing.Color[]' $path.PointCount
    for ($i = 0; $i -lt $path.PointCount; $i++) { $arr[$i] = $outer }
    $pgb.SurroundColors = $arr
    $g.FillPath($pgb, $path)
    $pgb.Dispose(); $path.Dispose()
}

function Draw-Glow($g, [single]$cx, [single]$cy, [single]$rx, [single]$ry, [System.Drawing.Color]$col, [int]$alpha) {
    $path = New-Object System.Drawing.Drawing2D.GraphicsPath
    $path.AddEllipse(($cx - $rx), ($cy - $ry), ($rx * 2), ($ry * 2))
    $pgb = New-Object System.Drawing.Drawing2D.PathGradientBrush($path)
    $pgb.CenterPoint = New-Object System.Drawing.PointF($cx, $cy)
    $pgb.CenterColor = [System.Drawing.Color]::FromArgb($alpha, $col.R, $col.G, $col.B)
    $sur = [System.Drawing.Color]::FromArgb(0, $col.R, $col.G, $col.B)
    $arr = New-Object 'System.Drawing.Color[]' $path.PointCount
    for ($i = 0; $i -lt $path.PointCount; $i++) { $arr[$i] = $sur }
    $pgb.SurroundColors = $arr
    $g.FillPath($pgb, $path)
    $pgb.Dispose(); $path.Dispose()
}

function New-RoundRect([single]$x, [single]$y, [single]$w, [single]$h, [single]$r) {
    $p = New-Object System.Drawing.Drawing2D.GraphicsPath
    $d = $r * 2
    $p.AddArc($x, $y, $d, $d, 180, 90)
    $p.AddArc(($x + $w - $d), $y, $d, $d, 270, 90)
    $p.AddArc(($x + $w - $d), ($y + $h - $d), $d, $d, 0, 90)
    $p.AddArc($x, ($y + $h - $d), $d, $d, 90, 90)
    $p.CloseFigure()
    return $p
}

# Smooth horizontal alpha fade drawn as strips (GDI+ alpha gradient brushes band badly).
function Fill-FadeH($g, [int]$x0, [int]$x1, [int]$y0, [int]$h, [int]$r, [int]$gr, [int]$b, [int]$a0, [int]$a1, [double]$holdFrac = 0.0) {
    $span = [Math]::Max(1, $x1 - $x0)
    $hold = [int]($span * $holdFrac)
    for ($x = $x0; $x -lt $x1; $x++) {
        $t = ($x - $x0 - $hold) / [double][Math]::Max(1, ($span - $hold))
        if ($t -lt 0) { $t = 0 }
        if ($t -gt 1) { $t = 1 }
        $s = $t * $t * (3 - 2 * $t)
        $a = [int]($a0 + ($a1 - $a0) * $s)
        if ($a -le 1) { continue }
        $br = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb($a, $r, $gr, $b))
        $g.FillRectangle($br, $x, $y0, 1, $h)
        $br.Dispose()
    }
}

# Smooth vertical alpha fade (strips).
function Fill-FadeV($g, [int]$y0, [int]$y1, [int]$x0, [int]$w, [int]$r, [int]$gr, [int]$b, [int]$a0, [int]$a1) {
    $span = [Math]::Max(1, $y1 - $y0)
    for ($y = $y0; $y -lt $y1; $y++) {
        $t = ($y - $y0) / [double]$span
        $s = $t * $t * (3 - 2 * $t)
        $a = [int]($a0 + ($a1 - $a0) * $s)
        if ($a -le 1) { continue }
        $br = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb($a, $r, $gr, $b))
        $g.FillRectangle($br, $x0, $y, $w, 1)
        $br.Dispose()
    }
}

function Draw-Embers($g, $rng, [single]$cx, [single]$cy, [single]$spreadX, [single]$spreadY, [int]$count) {
    $palette = @(
        (C 255 214 120), (C 255 170 80), (C 255 120 50), (C 255 90 44), (C 255 236 190)
    )
    for ($i = 0; $i -lt $count; $i++) {
        $ang = $rng.NextDouble() * [Math]::PI * 2
        $rad = [Math]::Sqrt($rng.NextDouble())
        $x = $cx + [Math]::Cos($ang) * $rad * $spreadX
        $y = $cy + [Math]::Sin($ang) * $rad * $spreadY
        $s = 3 + $rng.Next(0, 8)
        $col = $palette[$rng.Next(0, $palette.Count)]
        $a = 120 + $rng.Next(0, 130)
        $brush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb($a, $col.R, $col.G, $col.B))
        $state = $g.Save()
        $g.TranslateTransform([single]$x, [single]$y)
        if ($rng.Next(0, 3) -eq 0) { $g.RotateTransform(45) }
        $g.FillRectangle($brush, [single](-$s / 2), [single](-$s / 2), [single]$s, [single]$s)
        $g.Restore($state)
        $brush.Dispose()
    }
}

# Small isometric voxel cube (front face, top face, side face).
function Draw-Cube($g, [single]$x, [single]$y, [single]$s, [double]$rot, [int]$a = 235) {
    $state = $g.Save()
    $g.TranslateTransform($x, $y)
    $g.RotateTransform([single]$rot)
    $front = New-Object System.Drawing.SolidBrush((C 255 132 48 $a))
    $top = New-Object System.Drawing.SolidBrush((C 255 206 118 $a))
    $side = New-Object System.Drawing.SolidBrush((C 208 66 30 $a))
    $half = $s / 2.0
    $dx = $s * 0.30; $dy = $s * 0.30
    $g.FillRectangle($front, [single](-$half), [single](-$half), [single]$s, [single]$s)
    $topPts = @(
        (New-Object System.Drawing.PointF([single](-$half), [single](-$half))),
        (New-Object System.Drawing.PointF([single](-$half + $dx), [single](-$half - $dy))),
        (New-Object System.Drawing.PointF([single]($half + $dx), [single](-$half - $dy))),
        (New-Object System.Drawing.PointF([single]$half, [single](-$half)))
    )
    $g.FillPolygon($top, $topPts)
    $sidePts = @(
        (New-Object System.Drawing.PointF([single]$half, [single](-$half))),
        (New-Object System.Drawing.PointF([single]($half + $dx), [single](-$half - $dy))),
        (New-Object System.Drawing.PointF([single]($half + $dx), [single]($half - $dy))),
        (New-Object System.Drawing.PointF([single]$half, [single]$half))
    )
    $g.FillPolygon($side, $sidePts)
    $front.Dispose(); $top.Dispose(); $side.Dispose()
    $g.Restore($state)
}

# ===========================================================================
# HERO BANNER 1600 x 340
# ===========================================================================
$W = 1600; $H = 340
$bmp = New-Object System.Drawing.Bitmap($W, $H, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
$g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic

# --- sky vertical gradient
$sky = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
    (New-Object System.Drawing.PointF(0, 0)), (New-Object System.Drawing.PointF(0, $H)), (C 8 7 17), (C 24 14 36))
$cb = New-Object System.Drawing.Drawing2D.ColorBlend(5)
$cb.Colors = @((C 8 7 17), (C 24 15 44), (C 86 32 56), (C 198 72 44), (C 255 152 66))
$cb.Positions = @(0.0, 0.36, 0.62, 0.84, 1.0)
$sky.InterpolationColors = $cb
$g.FillRectangle($sky, 0, 0, $W, $H)

# --- stars
$rng = New-Object System.Random(2019)
for ($i = 0; $i -lt 150; $i++) {
    $x = $rng.Next(0, $W); $y = $rng.Next(0, [int]($H * 0.44))
    $s = 1 + ($rng.NextDouble() * 1.7)
    $a = 40 + $rng.Next(0, 150)
    $b = New-Object System.Drawing.SolidBrush((C 236 232 255 $a))
    $g.FillEllipse($b, [single]$x, [single]$y, [single]$s, [single]$s)
    $b.Dispose()
}

# --- sun glow + disc behind ridge
$sunX = 1215.0; $sunY = 258.0
Draw-Glow $g $sunX $sunY 560 300 (C 255 136 56) 120
Draw-Glow $g $sunX $sunY 260 170 (C 255 190 100) 150
$sunBrush = New-Object System.Drawing.SolidBrush((C 255 228 170 235))
$g.FillEllipse($sunBrush, [single]($sunX - 40), [single]($sunY - 40), 80, 80)
$sunBrush.Dispose()

# --- far voxel ridge (stepped peaks)
$farBrush = New-Object System.Drawing.SolidBrush((C 64 36 76))
$fx = 0.0
$step = 24.0
while ($fx -lt $W) {
    $u = $fx / [double]$W
    $peak1 = 108 * [Math]::Exp(-[Math]::Pow(($u - 0.72) / 0.16, 2))
    $peak2 = 70 * [Math]::Exp(-[Math]::Pow(($u - 0.42) / 0.12, 2))
    $peak3 = 54 * [Math]::Exp(-[Math]::Pow(($u - 0.93) / 0.09, 2))
    $hgt = 26 + $peak1 + $peak2 + $peak3 + 6 * [Math]::Sin($fx * 0.11)
    $top = 286 - $hgt
    $g.FillRectangle($farBrush, [single]$fx, [single]$top, [single]$step, [single]($H - $top))
    $fx += $step
}
$farBrush.Dispose()

# --- warm haze on horizon
Draw-Glow $g 1170 290 760 110 (C 255 150 70) 95

# --- mid voxel ridge
$midBrush = New-Object System.Drawing.SolidBrush((C 33 22 48))
$fx = -12.0
while ($fx -lt $W) {
    $u = $fx / [double]$W
    $peak1 = 54 * [Math]::Exp(-[Math]::Pow(($u - 0.78) / 0.10, 2))
    $peak2 = 40 * [Math]::Exp(-[Math]::Pow(($u - 0.50) / 0.09, 2))
    $peak3 = 34 * [Math]::Exp(-[Math]::Pow(($u - 0.12) / 0.12, 2))
    $hgt = 18 + $peak1 + $peak2 + $peak3 + 5 * [Math]::Sin($fx * 0.09 + 1.0)
    $top = 304 - $hgt
    $g.FillRectangle($midBrush, [single]$fx, [single]$top, [single]$step, [single]($H - $top))
    $fx += $step
}
$midBrush.Dispose()

# --- voxel pines along the near ridge
function Draw-Pine($g, [single]$x, [single]$baseY, [single]$h, [System.Drawing.Color]$col) {
    $br = New-Object System.Drawing.SolidBrush($col)
    $trunkW = 4; $trunkH = $h * 0.20
    $g.FillRectangle($br, [single]($x - $trunkW / 2), [single]($baseY - $trunkH), [single]$trunkW, [single]$trunkH)
    $tiers = 4
    for ($t = 0; $t -lt $tiers; $t++) {
        $frac = $t / $tiers
        $tw = $h * 0.42 * (1 - $frac * 0.70)
        $ty = $baseY - $trunkH - ($t + 1) * ($h * 0.205)
        $g.FillRectangle($br, [single]($x - $tw / 2), [single]$ty, [single]$tw, [single]($h * 0.22))
    }
    $br.Dispose()
}
$pineXs = 60, 150, 270, 410, 560, 700, 840, 960, 1010, 1330, 1400, 1480, 1552
foreach ($px in $pineXs) {
    $ph = 34 + $rng.Next(0, 26)
    Draw-Pine $g ([single]($px + $rng.Next(-10, 11))) ([single](314 + $rng.Next(-6, 5))) ([single]$ph) (C 15 11 24)
}

# --- near ground strip
$groundBrush = New-Object System.Drawing.SolidBrush((C 11 9 17))
$g.FillRectangle($groundBrush, 0, 308, $W, 32)
$groundBrush.Dispose()

# --- embers glow behind emblem
$emX = 1206.0; $emBase = 310.0; $emH = 258.0; $emW = 196.0
Draw-Glow $g $emX ($emBase - 118) 250 220 (C 255 120 40) 120

# floating voxel cubes around emblem (behind flames)
Draw-Cube $g ($emX - 148) ($emBase - 178) 15 0 215
Draw-Cube $g ($emX + 150) ($emBase - 150) 18 0 225
Draw-Cube $g ($emX + 118) ($emBase - 224) 12 0 205
Draw-Cube $g ($emX - 116) ($emBase - 236) 11 0 195
Draw-Cube $g ($emX + 64) ($emBase - 256) 10 0 190
Draw-Cube $g ($emX - 182) ($emBase - 96) 12 0 190
Draw-Cube $g ($emX + 186) ($emBase - 74) 13 0 190

# back wing licks
Fill-Flame $g ($emX - 78) ($emBase - 22) ($emH * 0.58) ($emW * 0.52) (C 255 158 70) (C 202 46 26 232)
Fill-Flame $g ($emX + 84) ($emBase - 28) ($emH * 0.54) ($emW * 0.50) (C 255 165 74) (C 212 52 28 232)
# main flame
Fill-Flame $g $emX $emBase $emH $emW (C 255 214 120 255) (C 246 74 32 255) 0.30
# inner core
Fill-Flame $g $emX ($emBase - 10) ($emH * 0.62) ($emW * 0.64) (C 255 248 214 255) (C 255 170 66 255) 0.28
# hottest core
Fill-Flame $g ($emX - 2) ($emBase - 16) ($emH * 0.34) ($emW * 0.38) (C 255 255 244 255) (C 255 226 140 255) 0.30

# embers rising around
Draw-Embers $g $rng ($emX + 6) ($emBase - 150) 190 128 34
Draw-Embers $g $rng ($emX + 24) ($emBase - 205) 110 72 12

# --- left text scrim (smooth, holds solid on the left 40%)
Fill-FadeH $g 0 1030 0 $H 9 8 14 252 0 0.42

# --- bottom fade into page background
Fill-FadeV $g 280 $H 0 $W 9 8 14 0 235

# --- top fade subtle
Fill-FadeV $g 0 46 0 $W 8 7 17 150 0

$g.Dispose()
$bmp.Save((Join-Path $assets 'hero.png'), [System.Drawing.Imaging.ImageFormat]::Png)
$bmp.Dispose()
Write-Output "wrote assets/hero.png"

# ===========================================================================
# ICON 256 x 256
# ===========================================================================
$S = 256
$ib = New-Object System.Drawing.Bitmap($S, $S, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
$ig = [System.Drawing.Graphics]::FromImage($ib)
$ig.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
$ig.Clear([System.Drawing.Color]::Transparent)

$bgPath = New-RoundRect 8 8 240 240 54
$bgBrush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
    (New-Object System.Drawing.PointF(0, 8)), (New-Object System.Drawing.PointF(0, 248)), (C 36 30 50), (C 12 10 18))
$ig.FillPath($bgBrush, $bgPath)
$bgBrush.Dispose()

# clip all inner glow/flame so nothing bleeds outside the rounded square
$ig.SetClip($bgPath)
Draw-Glow $ig 128 168 146 146 (C 255 120 44) 165
$hl = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
    (New-Object System.Drawing.PointF(0, 8)), (New-Object System.Drawing.PointF(0, 96)), (C 255 255 255 26), (C 255 255 255 0))
$ig.FillRectangle($hl, 0, 0, $S, 96)
$hl.Dispose()

$rng2 = New-Object System.Random(6767)
Draw-Embers $ig $rng2 128 96 78 70 14
Fill-Flame $ig 98 212 142 82 (C 255 160 70) (C 206 48 28 235)
Fill-Flame $ig 164 214 128 78 (C 255 165 72) (C 214 52 28 235)
Fill-Flame $ig 128 218 178 118 (C 255 214 120 255) (C 246 74 32 255) 0.30
Fill-Flame $ig 128 214 112 82 (C 255 248 214 255) (C 255 170 66 255) 0.28
Fill-Flame $ig 127 208 62 50 (C 255 255 244 255) (C 255 226 140 255) 0.30
$ig.ResetClip()

# inner border ring
$ring = New-RoundRect 10 10 236 236 52
$ringPen = New-Object System.Drawing.Pen((C 255 255 255 24), 2.4)
$ig.DrawPath($ringPen, $ring)
$ringPen.Dispose(); $ring.Dispose(); $bgPath.Dispose()

$ig.Dispose()
$ib.Save((Join-Path $assets 'icon.png'), [System.Drawing.Imaging.ImageFormat]::Png)
$ib.Dispose()
Write-Output "wrote assets/icon.png"
