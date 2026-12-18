# Build an original two-note wheel glyph in straight RGBA, independent of the installed icon.
Add-Type -AssemblyName System.Drawing
$img=[Drawing.Bitmap]::new(1024,1024)
$g=[Drawing.Graphics]::FromImage($img)
$g.SmoothingMode='AntiAlias'
$g.ScaleTransform(4,4)
$rect=[Drawing.Rectangle]::new(6,6,244,244)
$ink=[Drawing.Drawing2D.LinearGradientBrush]::new($rect,[Drawing.Color]::FromArgb(255,255,78,104),[Drawing.Color]::FromArgb(255,196,5,73),70.0)
$g.FillEllipse($ink,$rect)
$white=[Drawing.Brushes]::White
$g.FillPolygon($white,[Drawing.Point[]]@([Drawing.Point]::new(95,77),[Drawing.Point]::new(189,55),[Drawing.Point]::new(189,157),[Drawing.Point]::new(174,157),[Drawing.Point]::new(174,86),[Drawing.Point]::new(110,101),[Drawing.Point]::new(110,176),[Drawing.Point]::new(95,176)))
foreach($p in @(@(83,176),@(162,157))){
 $s=$g.Save()
 $g.TranslateTransform($p[0],$p[1])
 $g.RotateTransform(-18)
 $g.FillEllipse($white,-28,-20,56,40)
 $g.Restore($s)
}
$g.Dispose()
$ink.Dispose()
$img.Save("$PSScriptRoot/../assets/netease-wheel.png",[Drawing.Imaging.ImageFormat]::Png)
$img.Dispose()
python "$PSScriptRoot/make_icon.py" "$PSScriptRoot/../assets/netease-wheel.png" "$PSScriptRoot/../assets/minuo_radio_icon_rgba.bin"
