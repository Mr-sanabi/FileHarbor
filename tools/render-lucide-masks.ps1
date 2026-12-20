#Requires -Version 5.1
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName PresentationCore, WindowsBase

$directory = Join-Path $PSScriptRoot '../rust-native/assets/lucide'
$pixels = 48
foreach ($file in Get-ChildItem -LiteralPath $directory -Filter '*.svg') {
    [xml]$svg = Get-Content -Raw -LiteralPath $file.FullName
    $visual = [Windows.Media.DrawingVisual]::new()
    $drawing = $visual.RenderOpen()
    $brush = [Windows.Media.Brushes]::Black
    $pen = [Windows.Media.Pen]::new($brush, [double]$svg.svg.'stroke-width')
    $pen.StartLineCap = $pen.EndLineCap = [Windows.Media.PenLineCap]::Round
    $pen.LineJoin = [Windows.Media.PenLineJoin]::Round
    $drawing.PushTransform([Windows.Media.ScaleTransform]::new($pixels / 24, $pixels / 24))
    foreach ($shape in $svg.svg.ChildNodes) {
        switch ($shape.LocalName) {
            'path' {
                $drawing.DrawGeometry($null, $pen, [Windows.Media.Geometry]::Parse($shape.d))
            }
            'circle' {
                $fill = if ($shape.fill -eq 'currentColor') { $brush } else { $null }
                $drawing.DrawEllipse($fill, $pen, [Windows.Point]::new($shape.cx, $shape.cy), $shape.r, $shape.r)
            }
            'rect' {
                $bounds = [Windows.Rect]::new($shape.x, $shape.y, $shape.width, $shape.height)
                $drawing.DrawRoundedRectangle($null, $pen, $bounds, $shape.rx, $shape.rx)
            }
            default { throw "Unsupported SVG element: $($shape.LocalName)" }
        }
    }
    $drawing.Pop()
    $drawing.Close()

    $bitmap = [Windows.Media.Imaging.RenderTargetBitmap]::new($pixels, $pixels, 96, 96, [Windows.Media.PixelFormats]::Pbgra32)
    $bitmap.Render($visual)
    $bgra = [byte[]]::new(4 * $pixels * $pixels)
    $bitmap.CopyPixels($bgra, 4 * $pixels, 0)
    $mask = [byte[]]::new($pixels * $pixels)
    for ($i = 0; $i -lt $mask.Length; $i++) {
        $mask[$i] = $bgra[4 * $i + 3]
    }
    [IO.File]::WriteAllBytes([IO.Path]::ChangeExtension($file.FullName, '.alpha'), $mask)
}
