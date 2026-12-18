Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

Add-Type -AssemblyName System.Drawing

$RepoRoot = Split-Path -Parent $PSScriptRoot
$AssetsDir = Join-Path $RepoRoot "docs\assets"
$IconsDir = Join-Path $RepoRoot "src-tauri\icons"

New-Item -ItemType Directory -Force -Path $AssetsDir | Out-Null
New-Item -ItemType Directory -Force -Path $IconsDir | Out-Null

function New-RoundedRectPath {
    param(
        [float]$X,
        [float]$Y,
        [float]$Width,
        [float]$Height,
        [float]$Radius
    )
    $path = New-Object System.Drawing.Drawing2D.GraphicsPath
    $d = $Radius * 2.0
    if ($d -gt $Width) { $d = $Width }
    if ($d -gt $Height) { $d = $Height }
    $path.AddArc($X, $Y, $d, $d, 180, 90)
    $path.AddArc($X + $Width - $d, $Y, $d, $d, 270, 90)
    $path.AddArc($X + $Width - $d, $Y + $Height - $d, $d, $d, 0, 90)
    $path.AddArc($X, $Y + $Height - $d, $d, $d, 90, 90)
    $path.CloseFigure()
    return $path
}

function Save-ResizedPng {
    param(
        [System.Drawing.Bitmap]$Source,
        [int]$Size,
        [string]$OutPath
    )
    $bmp = New-Object System.Drawing.Bitmap($Size, $Size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)
    $g.DrawImage($Source, 0, 0, $Size, $Size)
    $g.Dispose()
    $bmp.Save($OutPath, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
}

function Save-MultiResolutionIco {
    param(
        [System.Drawing.Bitmap]$Source,
        [int[]]$Sizes,
        [string]$OutPath
    )
    $frames = @()
    foreach ($s in $Sizes) {
        $bmp = New-Object System.Drawing.Bitmap($s, $s, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
        $g = [System.Drawing.Graphics]::FromImage($bmp)
        $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality
        $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
        $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
        $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
        $g.Clear([System.Drawing.Color]::Transparent)
        $g.DrawImage($Source, 0, 0, $s, $s)
        $g.Dispose()

        $ms = New-Object System.IO.MemoryStream
        $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
        $bmp.Dispose()
        $frames += ,@{ Size = $s; Bytes = $ms.ToArray() }
        $ms.Dispose()
    }

    $fs = [System.IO.File]::Open($OutPath, [System.IO.FileMode]::Create, [System.IO.FileAccess]::Write)
    $bw = New-Object System.IO.BinaryWriter($fs)

    # ICONDIR header (6 bytes)
    $bw.Write([UInt16]0)
    $bw.Write([UInt16]1)
    $bw.Write([UInt16]$frames.Count)

    $offset = 6 + (16 * $frames.Count)
    foreach ($frame in $frames) {
        $dim = if ($frame.Size -ge 256) { [byte]0 } else { [byte]$frame.Size }
        $bw.Write($dim)                          # bWidth
        $bw.Write($dim)                          # bHeight
        $bw.Write([byte]0)                       # bColorCount
        $bw.Write([byte]0)                       # bReserved
        $bw.Write([UInt16]1)                     # wPlanes
        $bw.Write([UInt16]32)                    # wBitCount
        $bw.Write([UInt32]$frame.Bytes.Length)   # dwBytesInRes
        $bw.Write([UInt32]$offset)               # dwImageOffset
        $offset += $frame.Bytes.Length
    }

    foreach ($frame in $frames) {
        $bw.Write($frame.Bytes)
    }

    $bw.Flush()
    $bw.Dispose()
    $fs.Dispose()
}

function New-AppIconBitmap {
    param([int]$Size = 1024)

    $bmp = New-Object System.Drawing.Bitmap($Size, $Size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)

    $margin = [float]($Size * 0.035)
    $boxSize = [float]($Size - 2.0 * $margin)
    $radius = [float]($Size * 0.215)
    $squircle = New-RoundedRectPath -X $margin -Y $margin -Width $boxSize -Height $boxSize -Radius $radius

    # Dark midnight navy squircle background gradient
    $bgRect = New-Object System.Drawing.RectangleF($margin, $margin, $boxSize, $boxSize)
    $bgBrush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
        $bgRect,
        [System.Drawing.Color]::FromArgb(255, 11, 17, 32),
        [System.Drawing.Color]::FromArgb(255, 23, 37, 84),
        45.0
    )
    $g.FillPath($bgBrush, $squircle)
    $bgBrush.Dispose()

    # Soft radial glow in the center using PathGradientBrush
    $g.SetClip($squircle)
    $glowPath = New-Object System.Drawing.Drawing2D.GraphicsPath
    $glowMargin = [float]($Size * 0.10)
    $glowSize = [float]($Size - 2.0 * $glowMargin)
    $glowPath.AddEllipse($glowMargin, $glowMargin, $glowSize, $glowSize)
    $pgb = New-Object System.Drawing.Drawing2D.PathGradientBrush($glowPath)
    $pgb.CenterColor = [System.Drawing.Color]::FromArgb(72, 34, 211, 238)
    $pgb.SurroundColors = @([System.Drawing.Color]::FromArgb(0, 59, 130, 246))
    $g.FillPath($pgb, $glowPath)
    $pgb.Dispose()
    $glowPath.Dispose()
    $g.ResetClip()

    # Crisp outer rim highlight
    $borderPen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(120, 59, 130, 246), [float]($Size * 0.018))
    $g.DrawPath($borderPen, $squircle)
    $borderPen.Dispose()
    $squircle.Dispose()

    # 5 symmetric rounded soundwave bars
    $barRatios = @(0.24, 0.48, 0.66, 0.48, 0.24)
    $barWidth = [float]($Size * 0.088)
    $barGap = [float]($Size * 0.056)
    $totalWidth = ($barRatios.Count * $barWidth) + (($barRatios.Count - 1) * $barGap)
    $startX = [float](($Size - $totalWidth) / 2.0)
    $centerY = [float]($Size / 2.0)

    for ($i = 0; $i -lt $barRatios.Count; $i++) {
        $h = [float]($Size * $barRatios[$i])
        $x = [float]($startX + $i * ($barWidth + $barGap))
        $y = [float]($centerY - ($h / 2.0))
        $barPath = New-RoundedRectPath -X $x -Y $y -Width $barWidth -Height $h -Radius ($barWidth / 2.0)

        # Subtle outer glow behind bar
        $glowPen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(48, 34, 211, 238), [float]($Size * 0.028))
        $g.DrawPath($glowPen, $barPath)
        $glowPen.Dispose()

        $barRect = New-Object System.Drawing.RectangleF($x, $y, $barWidth, $h)
        $barBrush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
            $barRect,
            [System.Drawing.Color]::FromArgb(255, 34, 211, 238),
            [System.Drawing.Color]::FromArgb(255, 59, 130, 246),
            90.0
        )
        $g.FillPath($barBrush, $barPath)
        $barBrush.Dispose()
        $barPath.Dispose()
    }

    $g.Dispose()
    return $bmp
}

function Save-ReadmeBanner {
    param(
        [System.Drawing.Bitmap]$IconBitmap,
        [string]$OutPath
    )

    $width = 1280
    $height = 720
    $centerY = $height / 2
    $bmp = New-Object System.Drawing.Bitmap($width, $height, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::AntiAliasGridFit
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality

    # Full background gradient
    $bgRect = New-Object System.Drawing.RectangleF(0, 0, $width, $height)
    $bgBrush = New-Object System.Drawing.Drawing2D.LinearGradientBrush(
        $bgRect,
        [System.Drawing.Color]::FromArgb(255, 11, 17, 32),
        [System.Drawing.Color]::FromArgb(255, 17, 24, 39),
        15.0
    )
    $g.FillRectangle($bgBrush, $bgRect)
    $bgBrush.Dispose()

    # Subtle dark tech grid
    $gridPen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(75, 30, 41, 59), 1.0)
    for ($gx = 0; $gx -le $width; $gx += 40) {
        $g.DrawLine($gridPen, $gx, 0, $gx, $height)
    }
    for ($gy = 0; $gy -le $height; $gy += 40) {
        $g.DrawLine($gridPen, 0, $gy, $width, $gy)
    }
    $gridPen.Dispose()

    # Soft radial ambient glow on the right side behind waveform
    $glowBluePath = New-Object System.Drawing.Drawing2D.GraphicsPath
    $glowBluePath.AddEllipse(700, ($centerY - 280), 660, 560)
    $glowBlueBrush = New-Object System.Drawing.Drawing2D.PathGradientBrush($glowBluePath)
    $glowBlueBrush.CenterColor = [System.Drawing.Color]::FromArgb(58, 59, 130, 246)
    $glowBlueBrush.SurroundColors = @([System.Drawing.Color]::FromArgb(0, 11, 17, 32))
    $g.FillPath($glowBlueBrush, $glowBluePath)
    $glowBlueBrush.Dispose()
    $glowBluePath.Dispose()

    $glowCyanPath = New-Object System.Drawing.Drawing2D.GraphicsPath
    $glowCyanPath.AddEllipse(830, ($centerY - 180), 420, 360)
    $glowCyanBrush = New-Object System.Drawing.Drawing2D.PathGradientBrush($glowCyanPath)
    $glowCyanBrush.CenterColor = [System.Drawing.Color]::FromArgb(46, 34, 211, 238)
    $glowCyanBrush.SurroundColors = @([System.Drawing.Color]::FromArgb(0, 11, 17, 32))
    $g.FillPath($glowCyanBrush, $glowCyanPath)
    $glowCyanBrush.Dispose()
    $glowCyanPath.Dispose()

    # Flowing audio waveform ribbons across the right half (clear of text)
    $waves = @(
        @{ Amp = 70.0; Freq = 0.019; Phase = 0.2; Color = [System.Drawing.Color]::FromArgb(45, 59, 130, 246); Width = 14.0 },
        @{ Amp = 70.0; Freq = 0.019; Phase = 0.2; Color = [System.Drawing.Color]::FromArgb(200, 59, 130, 246); Width = 3.5 },
        @{ Amp = 48.0; Freq = 0.027; Phase = 1.6; Color = [System.Drawing.Color]::FromArgb(50, 34, 211, 238); Width = 12.0 },
        @{ Amp = 48.0; Freq = 0.027; Phase = 1.6; Color = [System.Drawing.Color]::FromArgb(230, 34, 211, 238); Width = 3.0 },
        @{ Amp = 28.0; Freq = 0.036; Phase = 2.9; Color = [System.Drawing.Color]::FromArgb(160, 125, 211, 252); Width = 2.0 }
    )

    $waveStartX = 740
    foreach ($w in $waves) {
        $pts = New-Object System.Collections.Generic.List[System.Drawing.PointF]
        for ($px = $waveStartX; $px -le $width + 8; $px += 8) {
            $norm = ($px - $waveStartX) / ($width - $waveStartX)
            if ($norm -gt 1.0) { $norm = 1.0 }
            $envelope = [Math]::Sin($norm * [Math]::PI)
            $py = $centerY + ([Math]::Sin($px * $w.Freq + $w.Phase) * $w.Amp * $envelope)
            $pts.Add((New-Object System.Drawing.PointF([float]$px, [float]$py)))
        }
        $pen = New-Object System.Drawing.Pen($w.Color, [float]$w.Width)
        $pen.LineJoin = [System.Drawing.Drawing2D.LineJoin]::Round
        $g.DrawCurve($pen, $pts.ToArray())
        $pen.Dispose()
    }

    # Draw generated icon emblem on left-center
    $iconDrawSize = 144
    $iconX = 76
    $iconY = [int](($height - $iconDrawSize) / 2)
    $g.DrawImage($IconBitmap, $iconX, $iconY, $iconDrawSize, $iconDrawSize)

    # Typography block to the right of icon
    $textX = [float]($iconX + $iconDrawSize + 38)
    $titleFont = New-Object System.Drawing.Font("Segoe UI", 76, [System.Drawing.FontStyle]::Bold, [System.Drawing.GraphicsUnit]::Pixel)
    $subFont = New-Object System.Drawing.Font("Segoe UI", 22, [System.Drawing.FontStyle]::Regular, [System.Drawing.GraphicsUnit]::Pixel)
    $tagFont = New-Object System.Drawing.Font("Segoe UI", 14, [System.Drawing.FontStyle]::Bold, [System.Drawing.GraphicsUnit]::Pixel)

    $titleBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 248, 250, 252))
    $subBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 148, 163, 184))
    $tagBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 56, 189, 248))

    $g.DrawString("ju", $titleFont, $titleBrush, $textX, ($centerY - 106.0))
    $g.DrawString("Local Voice Input & Audio Analysis Platform", $subFont, $subBrush, ($textX + 4.0), ($centerY - 8.0))
    $g.DrawString("LOCAL GGUF WHISPER  |  SINGLE BINARY  |  WINDOWS & MACOS", $tagFont, $tagBrush, ($textX + 4.0), ($centerY + 38.0))

    $titleFont.Dispose()
    $subFont.Dispose()
    $tagFont.Dispose()
    $titleBrush.Dispose()
    $subBrush.Dispose()
    $tagBrush.Dispose()

    # Subtle bottom accent line
    $accentPen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(140, 59, 130, 246), 3.0)
    $g.DrawLine($accentPen, 0, $height - 2, $width, $height - 2)
    $accentPen.Dispose()

    $g.Dispose()
    $bmp.Save($OutPath, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
}

$masterIcon = New-AppIconBitmap -Size 1024

$masterIconPath = Join-Path $AssetsDir "icon.png"
$masterIcon.Save($masterIconPath, [System.Drawing.Imaging.ImageFormat]::Png)

Save-ResizedPng -Source $masterIcon -Size 32 -OutPath (Join-Path $IconsDir "32x32.png")
Save-ResizedPng -Source $masterIcon -Size 128 -OutPath (Join-Path $IconsDir "128x128.png")
Save-ResizedPng -Source $masterIcon -Size 256 -OutPath (Join-Path $IconsDir "128x128@2x.png")
Save-MultiResolutionIco -Source $masterIcon -Sizes @(16, 32, 48, 64, 128, 256) -OutPath (Join-Path $IconsDir "icon.ico")

$bannerPath = Join-Path $AssetsDir "banner.png"
Save-ReadmeBanner -IconBitmap $masterIcon -OutPath $bannerPath

$masterIcon.Dispose()

Write-Output "Generated assets:"
Get-Item $masterIconPath, $bannerPath, (Join-Path $IconsDir "32x32.png"), (Join-Path $IconsDir "128x128.png"), (Join-Path $IconsDir "128x128@2x.png"), (Join-Path $IconsDir "icon.ico") | ForEach-Object {
    Write-Output ("  {0} ({1} bytes)" -f $_.FullName, $_.Length)
}
