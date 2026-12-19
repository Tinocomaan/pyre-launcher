# Generates assets/icon.icns (macOS app icon) from assets/icon.png (256x256).
# Run from the repository root:  powershell -ExecutionPolicy Bypass -File tools/make-icns.ps1
# The icns file is checked in; this script only regenerates it when the source art changes.
Add-Type -AssemblyName System.Drawing

$root = Split-Path -Parent $PSScriptRoot
$srcPath = Join-Path $root 'assets\icon.png'
$outPath = Join-Path $root 'assets\icon.icns'

$src = [System.Drawing.Image]::FromFile($srcPath)
try {
    function Get-ResizedPng([System.Drawing.Image]$image, [int]$size) {
        if ($image.Width -eq $size -and $image.Height -eq $size) {
            $ms = New-Object System.IO.MemoryStream
            $image.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
            return ,$ms.ToArray()
        }
        $bmp = New-Object System.Drawing.Bitmap $size, $size, ([System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
        $g = [System.Drawing.Graphics]::FromImage($bmp)
        try {
            $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
            $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
            $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
            $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
            $g.CompositingMode = [System.Drawing.Drawing2D.CompositingMode]::SourceCopy
            $g.Clear([System.Drawing.Color]::Transparent)
            $g.DrawImage($image, 0, 0, $size, $size)
        } finally {
            $g.Dispose()
        }
        $ms = New-Object System.IO.MemoryStream
        try {
            $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
            return ,$ms.ToArray()
        } finally {
            $ms.Dispose()
            $bmp.Dispose()
        }
    }

    # OSType -> pixel size. PNG payloads are valid in all of these modern chunks.
    $entries = @(
        @('icp4', 16),
        @('icp5', 32),
        @('icp6', 64),
        @('ic07', 128),
        @('ic08', 256),
        @('ic09', 512),
        @('ic11', 32),
        @('ic12', 64),
        @('ic13', 256),
        @('ic14', 512)
    )

    $body = New-Object System.IO.MemoryStream
    foreach ($entry in $entries) {
        $type = $entry[0]
        $size = [int]$entry[1]
        $png = Get-ResizedPng $src $size
        $len = 8 + $png.Length
        $typeBytes = [System.Text.Encoding]::ASCII.GetBytes($type)
        $body.Write($typeBytes, 0, 4)
        $lenBytes = [BitConverter]::GetBytes([int]$len)
        [Array]::Reverse($lenBytes)
        $body.Write($lenBytes, 0, 4)
        $body.Write($png, 0, $png.Length)
        "  $type ${size}px  $($png.Length) bytes"
    }
    $bodyBytes = $body.ToArray()
    $total = 8 + $bodyBytes.Length
    $ms = New-Object System.IO.MemoryStream
    $ms.Write([System.Text.Encoding]::ASCII.GetBytes('icns'), 0, 4)
    $totalBytes = [BitConverter]::GetBytes([int]$total)
    [Array]::Reverse($totalBytes)
    $ms.Write($totalBytes, 0, 4)
    $ms.Write($bodyBytes, 0, $bodyBytes.Length)
    [System.IO.File]::WriteAllBytes($outPath, $ms.ToArray())
    "Wrote $outPath ($total bytes)"
} finally {
    $src.Dispose()
}
