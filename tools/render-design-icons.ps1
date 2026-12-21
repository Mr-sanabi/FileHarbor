#Requires -Version 5.1
# Renders the icons of the approved design to 48x48 coverage masks.
# Each mask is one colour layer; the UI composites the layers at paint time.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName PresentationCore, WindowsBase

$directory = Join-Path $PSScriptRoot '../rust-native/assets/design'
$pixels = 48
# name, view box, then shapes: fill|stroke:<width>, kind, data
$icons = @(
    @('folder-back', 16, @('fill', 'path', 'M1.5 3h4.4l1.5 1.5h7.1V13h-13z')),
    @('folder-front', 16, @('fill', 'path', 'M1.5 6h13v7h-13z')),
    @('open-folder', 16, @('fill', 'path', 'M1.5 3.5h4.2l1.5 1.5h7.3v8.5h-13z')),
    @('file-body', 16, @('fill', 'path', 'M3.5 1.5h6l3 3v10h-9z')),
    @('file-fold', 16, @('stroke:1', 'path', 'M9.5 1.5v3h3')),
    @('drive-body', 16, @('fill', 'rect', '1.5 5 13 6.5 1.5')),
    @('drive-edge', 16, @('stroke:1', 'rect', '1.5 5 13 6.5 1.5')),
    @('drive-led', 16, @('fill', 'circle', '11.8 8.2 0.9')),
    @('chevron-right', 10, @('stroke:1.3', 'path', 'M3.5 2l3 3-3 3')),
    @('chevron-down', 10, @('stroke:1.3', 'path', 'M2 3.5l3 3 3-3')),
    @('dropdown', 10, @('stroke:1', 'path', 'M2 4l3 3 3-3')),
    @('gear', 16, @('stroke:1', 'circle', '8 8 2.2'), @('stroke:1', 'path', 'M8 1.5v2M8 12.5v2M1.5 8h2M12.5 8h2M3.4 3.4l1.4 1.4M11.2 11.2l1.4 1.4M3.4 12.6l1.4-1.4M11.2 4.8l1.4-1.4')),
    @('rescan', 16, @('stroke:1.6', 'path', 'M13 8a5 5 0 1 1-1.5-3.5M13 2.5V5h-2.5')),
    @('search', 16, @('stroke:1.4', 'circle', '7 7 4.5'), @('stroke:1.4', 'path', 'M10.5 10.5l3.5 3.5')),
    @('stop', 12, @('fill', 'rect', '2 2 8 8 1')),
    @('warning', 16, @('stroke:1.3', 'path', 'M8 1.8l6.5 11.7h-13z'), @('stroke:1.4', 'path', 'M8 6v3.6M8 11v.9')),
    @('close', 12, @('stroke:1.4', 'path', 'M2.5 2.5l7 7M9.5 2.5l-7 7')),
    @('app-frame', 16, @('stroke:1', 'rect', '1.5 2.5 13 11 2')),
    @('app-bars', 16, @('fill', 'path', 'M4 9h2v3h-2zM7 6h2v6h-2zM10 7.5h2v4.5h-2z'))
)
foreach ($icon in $icons) {
    $name, $box = $icon[0], $icon[1]
    $visual = [Windows.Media.DrawingVisual]::new()
    $drawing = $visual.RenderOpen()
    $brush = [Windows.Media.Brushes]::Black
    $drawing.PushTransform([Windows.Media.ScaleTransform]::new($pixels / $box, $pixels / $box))
    foreach ($shape in $icon[2..($icon.Count - 1)]) {
        $mode, $kind, $data = $shape
        $fill = $null
        $pen = $null
        if ($mode -eq 'fill') { $fill = $brush } else {
            $pen = [Windows.Media.Pen]::new($brush, [double]($mode.Split(':')[1]))
        }
        $n = if ($kind -eq 'path') { $null } else { $data.Split(' ') | ForEach-Object { [double]$_ } }
        switch ($kind) {
            'path' { $drawing.DrawGeometry($fill, $pen, [Windows.Media.Geometry]::Parse($data)) }
            'circle' { $drawing.DrawEllipse($fill, $pen, [Windows.Point]::new($n[0], $n[1]), $n[2], $n[2]) }
            'rect' { $drawing.DrawRoundedRectangle($fill, $pen, [Windows.Rect]::new($n[0], $n[1], $n[2], $n[3]), $n[4], $n[4]) }
        }
    }
    $drawing.Pop()
    $drawing.Close()
    $bitmap = [Windows.Media.Imaging.RenderTargetBitmap]::new($pixels, $pixels, 96, 96, [Windows.Media.PixelFormats]::Pbgra32)
    $bitmap.Render($visual)
    $bgra = [byte[]]::new(4 * $pixels * $pixels)
    $bitmap.CopyPixels($bgra, 4 * $pixels, 0)
    $mask = [byte[]]::new($pixels * $pixels)
    for ($i = 0; $i -lt $mask.Length; $i++) { $mask[$i] = $bgra[4 * $i + 3] }
    [IO.File]::WriteAllBytes((Join-Path $directory "$name.alpha"), $mask)
}
