#Requires -Version 5.1
# Renders the app icon of the approved design, in its accent colour, to FileHarbor.ico.
# The shapes are app-frame and app-bars of render-design-icons.ps1.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName PresentationCore, WindowsBase

$path = Join-Path $PSScriptRoot '../rust-native/assets/app/FileHarbor.ico'
$sizes = 16, 20, 24, 32, 40, 48, 64, 128, 256
$brush = [Windows.Media.SolidColorBrush]::new([Windows.Media.Color]::FromRgb(0x5B, 0x9B, 0xE6))
$bars = [Windows.Media.Geometry]::Parse('M4 9h2v3h-2zM7 6h2v6h-2zM10 7.5h2v4.5h-2z')

$images = foreach ($size in $sizes) {
    $visual = [Windows.Media.DrawingVisual]::new()
    $drawing = $visual.RenderOpen()
    $drawing.PushTransform([Windows.Media.ScaleTransform]::new($size / 16, $size / 16))
    $drawing.DrawRoundedRectangle($null, [Windows.Media.Pen]::new($brush, 1), [Windows.Rect]::new(1.5, 2.5, 13, 11), 2, 2)
    $drawing.DrawGeometry($brush, $null, $bars)
    $drawing.Pop()
    $drawing.Close()
    $bitmap = [Windows.Media.Imaging.RenderTargetBitmap]::new($size, $size, 96, 96, [Windows.Media.PixelFormats]::Pbgra32)
    $bitmap.Render($visual)
    $stream = [IO.MemoryStream]::new()
    if ($size -eq 256) {
        $encoder = [Windows.Media.Imaging.PngBitmapEncoder]::new()
        $encoder.Frames.Add([Windows.Media.Imaging.BitmapFrame]::Create($bitmap))
        $encoder.Save($stream)
    } else {
        # A bottom-up bitmap with straight alpha, then an empty 1-bit mask.
        $straight = [Windows.Media.Imaging.FormatConvertedBitmap]::new($bitmap, [Windows.Media.PixelFormats]::Bgra32, $null, 0)
        $pixels = [byte[]]::new(4 * $size * $size)
        $straight.CopyPixels($pixels, 4 * $size, 0)
        $writer = [IO.BinaryWriter]::new($stream)
        $writer.Write([int]40); $writer.Write([int]$size); $writer.Write([int](2 * $size))
        $writer.Write([int16]1); $writer.Write([int16]32)
        $writer.Write([byte[]]::new(24))
        for ($row = $size - 1; $row -ge 0; $row--) { $writer.Write($pixels, 4 * $size * $row, 4 * $size) }
        $writer.Write([byte[]]::new([int][Math]::Ceiling($size / 32) * 4 * $size))
        $writer.Flush()
    }
    , $stream.ToArray()
}

$file = [IO.MemoryStream]::new()
$writer = [IO.BinaryWriter]::new($file)
$writer.Write([int16]0); $writer.Write([int16]1); $writer.Write([int16]$sizes.Count)
$offset = 6 + 16 * $sizes.Count
for ($i = 0; $i -lt $sizes.Count; $i++) {
    $side = [byte]($sizes[$i] % 256)
    $writer.Write($side); $writer.Write($side); $writer.Write([int16]0)
    $writer.Write([int16]1); $writer.Write([int16]32)
    $writer.Write([int]$images[$i].Length); $writer.Write([int]$offset)
    $offset += $images[$i].Length
}
foreach ($image in $images) { $writer.Write([byte[]]$image) }
$writer.Flush()
[IO.File]::WriteAllBytes($path, $file.ToArray())
