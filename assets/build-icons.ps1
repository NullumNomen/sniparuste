# Renders the SVG files to .ico with Edge. Run after changing an SVG:
#   powershell -ExecutionPolicy Bypass -File assets\build-icons.ps1
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$sizes = 16, 20, 24, 32, 40, 48, 64, 256
$icons = [ordered]@{ 'app' = 'app'; 'tray-dark' = 'tray-dark'; 'tray-light' = 'tray-light' }
$tmp = Join-Path $env:TEMP ("icons-" + [guid]::NewGuid()); New-Item -ItemType Directory $tmp | Out-Null
$edge = "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe"
try {
    # One transparent sheet: a row per icon, a 256 px cell per size.
    $html = '<!doctype html><style>body{margin:0}img{position:absolute}</style>'
    $row = 0
    foreach ($n in $icons.Keys) {
        $col = 0
        foreach ($s in $sizes) {
            $f = if ($n -eq 'app' -and $s -le 24) { 'app-small' } else { $n }
            $uri = 'data:image/svg+xml;base64,' + [Convert]::ToBase64String([IO.File]::ReadAllBytes("$PSScriptRoot\$f.svg"))
            $html += "<img src='$uri' style='left:$($col*256)px;top:$($row*256)px;width:${s}px;height:${s}px'>"
            $col++
        }
        $row++
    }
    [IO.File]::WriteAllText("$tmp\sheet.html", $html)
    $a = '--headless', '--disable-gpu', '--no-first-run', '--force-device-scale-factor=1', '--default-background-color=00000000',
        "--user-data-dir=`"$tmp\profile`"", "--window-size=$($sizes.Count*256),$($icons.Count*256)",
        "--screenshot=`"$tmp\sheet.png`"", "`"file:///$($tmp.Replace('\','/'))/sheet.html`""
    $p = Start-Process $edge -ArgumentList $a -PassThru
    if (-not $p.WaitForExit(40000)) { $p.Kill(); throw 'Edge did not finish' }
    $sheet = New-Object Drawing.Bitmap "$tmp\sheet.png"
    $row = 0
    foreach ($n in $icons.Keys) {
        $images = @(); $col = 0
        # The tray never asks for large sizes.
        $use = @($sizes | Where-Object { $n -eq 'app' -or $_ -le 48 })
        foreach ($s in $use) {
            $b = $sheet.Clone((New-Object Drawing.Rectangle ($col*256), ($row*256), $s, $s), 'Format32bppArgb')
            $m = New-Object IO.MemoryStream
            if ($s -ge 256) { $b.Save($m, [Drawing.Imaging.ImageFormat]::Png) }
            else {
                # Classic 32-bit bitmap entry: header, bottom-up BGRA, empty mask.
                $w = New-Object IO.BinaryWriter $m
                $w.Write(40); $w.Write($s); $w.Write($s * 2); $w.Write([int16]1); $w.Write([int16]32)
                1..6 | ForEach-Object { $w.Write(0) }
                for ($y = $s - 1; $y -ge 0; $y--) { for ($x = 0; $x -lt $s; $x++) { $w.Write($b.GetPixel($x, $y).ToArgb()) } }
                $w.Write((New-Object byte[] ([int][math]::Ceiling($s / 32) * 4 * $s)))
            }
            $images += , $m.ToArray(); $b.Dispose(); $col++
        }
        $o = New-Object IO.MemoryStream; $w = New-Object IO.BinaryWriter $o
        $w.Write([int16]0); $w.Write([int16]1); $w.Write([int16]$use.Count)
        $at = 6 + 16 * $use.Count
        for ($i = 0; $i -lt $use.Count; $i++) {
            $d = [byte]($use[$i] % 256)
            $w.Write($d); $w.Write($d); $w.Write([int16]0); $w.Write([int16]1); $w.Write([int16]32)
            $w.Write([int]$images[$i].Length); $w.Write([int]$at); $at += $images[$i].Length
        }
        foreach ($i in $images) { $w.Write([byte[]]$i) }
        [IO.File]::WriteAllBytes("$PSScriptRoot\$($icons[$n]).ico", $o.ToArray())
        $row++
    }
    $sheet.Dispose()
} finally { Start-Sleep -Milliseconds 300; Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue }
