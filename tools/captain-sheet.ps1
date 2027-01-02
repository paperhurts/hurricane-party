<#
    captain-sheet.ps1 - make Cap'n Capy's pack from his painted strips (D289).

      powershell -NoProfile -ExecutionPolicy Bypass -File tools\captain-sheet.ps1

    Reads design\sprites\captain\smooth\*.png and writes sheet.png,
    sheet@2x.png and companion.json into skins\companions\captain. The same
    strips give the same pixels every time.

    sheet.ps1 is the packer for everyone else's art: one pose per file, all at
    one scale, in a square cell. His strips are not that. Each was drawn at a
    zoom of its own, his cell is taller than it is wide, and his dance is a
    routine with poses held and mirrored. All of that is in the tables below.

    Every pose is cut straight from its strip to the cell, once at 1x and once
    at 2x, so neither is a copy of the other.

    Windows PowerShell 5.1, System.Drawing only. See docs/companion-art.md.
#>
param(
    [string]$In = "",
    [string]$Out = ""
)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
if (-not $In) { $In = Join-Path $root "design\sprites\captain\smooth" }
if (-not $Out) { $Out = Join-Path $root "skins\companions\captain" }

Add-Type -AssemblyName System.Drawing
Add-Type -ReferencedAssemblies System.Drawing @"
using System;
using System.Collections.Generic;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;

// A picture as bytes, blue green red alpha, not premultiplied.
public class Pic {
    public int W, H; public byte[] P;
    public Pic(int w, int h) { W = w; H = h; P = new byte[w * h * 4]; }

    public static Pic Load(string path) {
        using (Bitmap b = new Bitmap(path)) {
            Pic p = new Pic(b.Width, b.Height);
            BitmapData d = b.LockBits(new Rectangle(0, 0, b.Width, b.Height), ImageLockMode.ReadOnly, PixelFormat.Format32bppArgb);
            for (int y = 0; y < p.H; y++) Marshal.Copy(new IntPtr(d.Scan0.ToInt64() + y * d.Stride), p.P, y * p.W * 4, p.W * 4);
            b.UnlockBits(d);
            return p;
        }
    }

    public void Save(string path) {
        using (Bitmap b = new Bitmap(W, H, PixelFormat.Format32bppArgb)) {
            BitmapData d = b.LockBits(new Rectangle(0, 0, W, H), ImageLockMode.WriteOnly, PixelFormat.Format32bppArgb);
            for (int y = 0; y < H; y++) Marshal.Copy(P, y * W * 4, new IntPtr(d.Scan0.ToInt64() + y * d.Stride), W * 4);
            b.UnlockBits(d);
            b.Save(path, ImageFormat.Png);
        }
    }

    public Pic Cut(int x0, int y0, int w, int h) {
        Pic o = new Pic(w, h);
        for (int y = 0; y < h; y++) {
            if (y0 + y >= H) break;
            Buffer.BlockCopy(P, ((y0 + y) * W + x0) * 4, o.P, y * w * 4, Math.Min(w, W - x0) * 4);
        }
        return o;
    }

    // Lay another picture over this one, its clear pixels too.
    public void Put(Pic o, int x0, int y0) {
        for (int y = 0; y < o.H; y++) Buffer.BlockCopy(o.P, y * o.W * 4, P, ((y0 + y) * W + x0) * 4, o.W * 4);
    }

    public Pic Mirrored() {
        Pic o = new Pic(W, H);
        for (int y = 0; y < H; y++) for (int x = 0; x < W; x++)
            Buffer.BlockCopy(P, (y * W + x) * 4, o.P, (y * W + W - 1 - x) * 4, 4);
        return o;
    }

    // What is drawn: left, top, right, bottom, the last two inside it.
    public int[] Drawn() {
        int[] b = { W, H, -1, -1 };
        for (int y = 0; y < H; y++) for (int x = 0; x < W; x++) if (P[(y * W + x) * 4 + 3] > 40) {
            b[0] = Math.Min(b[0], x); b[1] = Math.Min(b[1], y); b[2] = Math.Max(b[2], x); b[3] = Math.Max(b[3], y);
        }
        return b;
    }

    // The middle of his yellow jacket, which stays put when an arm goes out.
    public double Jacket() {
        long sum = 0, n = 0;
        for (int i = 0; i < W * H; i++) {
            int b = P[i * 4], g = P[i * 4 + 1], r = P[i * 4 + 2], a = P[i * 4 + 3];
            if (a > 200 && r > 210 && g > 140 && b < 70) { sum += i % W; n++; }
        }
        return (double)sum / n;
    }

    // Asleep, the gap under the boombox's handle is still white paper. Clears
    // the biggest white patch that reaches into the box, and the edge round
    // it, paper mixed into black outline, as far as it is light.
    public int ClearPaper(int x0, int y0, int x1, int y1) {
        bool[] seen = new bool[W * H]; List<int> best = new List<int>();
        for (int y = y0; y < y1; y++) for (int x = x0; x < x1; x++) {
            if (seen[y * W + x] || !White(y * W + x)) continue;
            List<int> blob = new List<int>(); Stack<int> todo = new Stack<int>();
            todo.Push(y * W + x); seen[y * W + x] = true;
            while (todo.Count > 0) {
                int q = todo.Pop(); blob.Add(q); int qx = q % W;
                int[] next = { qx > 0 ? q - 1 : -1, qx < W - 1 ? q + 1 : -1, q - W, q + W };
                foreach (int k in next) if (k >= 0 && k < W * H && !seen[k] && White(k)) { seen[k] = true; todo.Push(k); }
            }
            if (blob.Count > best.Count) best = blob;
        }
        HashSet<int> hole = new HashSet<int>(best), edge = new HashSet<int>();
        foreach (int q in best) for (int dy = -1; dy <= 1; dy++) for (int dx = -1; dx <= 1; dx++)
            if (!hole.Contains(q + dy * W + dx)) edge.Add(q + dy * W + dx);
        foreach (int q in edge) {
            double light = (P[q * 4] + P[q * 4 + 1] + P[q * 4 + 2]) / 3.0 / 255.0;
            P[q * 4 + 3] = (byte)(P[q * 4 + 3] * (1 - light));
            P[q * 4] = P[q * 4 + 1] = P[q * 4 + 2] = 0;
        }
        foreach (int q in hole) P[q * 4] = P[q * 4 + 1] = P[q * 4 + 2] = P[q * 4 + 3] = 0;
        return best.Count;
    }
    bool White(int i) { return P[i * 4] > 200 && P[i * 4 + 1] > 200 && P[i * 4 + 2] > 200 && P[i * 4 + 3] > 200; }

    // The part of this picture from (x0, y0) to (x1, y1), which may be
    // fractions and may run off it into clear, at w by h. Lanczos to shrink,
    // bicubic to move by part of a pixel. In whole numbers and not GDI+'s own
    // scaler, so that the same strip always comes out the same.
    public Pic Part(double x0, double y0, double x1, double y1, int w, int h, bool lanczos) {
        byte[] m = new byte[P.Length];
        for (int i = 0; i < P.Length; i += 4) {
            int a = P[i + 3]; m[i + 3] = (byte)a;
            for (int c = 0; c < 3; c++) { int t = P[i + c] * a + 128; m[i + c] = (byte)(((t >> 8) + t) >> 8); }
        }
        int[] from; int[][] by;
        Weights(x0, x1, w, lanczos, out from, out by);
        byte[] mid = new byte[w * H * 4];
        for (int y = 0; y < H; y++) for (int x = 0; x < w; x++) for (int c = 0; c < 4; c++) {
            int s = 1 << 21;
            for (int k = 0; k < by[x].Length; k++) { int q = from[x] + k; if (q >= 0 && q < W) s += m[(y * W + q) * 4 + c] * by[x][k]; }
            mid[(y * w + x) * 4 + c] = Byte8(s);
        }
        Weights(y0, y1, h, lanczos, out from, out by);
        Pic o = new Pic(w, h);
        for (int y = 0; y < h; y++) for (int x = 0; x < w; x++) for (int c = 0; c < 4; c++) {
            int s = 1 << 21;
            for (int k = 0; k < by[y].Length; k++) { int q = from[y] + k; if (q >= 0 && q < H) s += mid[(q * w + x) * 4 + c] * by[y][k]; }
            o.P[(y * w + x) * 4 + c] = Byte8(s);
        }
        for (int i = 0; i < o.P.Length; i += 4) {
            int a = o.P[i + 3];
            if (a != 0 && a != 255) for (int c = 0; c < 3; c++) o.P[i + c] = (byte)Math.Min(255, 255 * o.P[i + c] / a);
        }
        return o;
    }
    static byte Byte8(int s) { s >>= 22; return (byte)(s < 0 ? 0 : s > 255 ? 255 : s); }

    // For each pixel out: the first pixel in that it draws on, and how much of
    // it and of those after it, in 22-bit fractions.
    static void Weights(double a, double b, int n, bool lanczos, out int[] from, out int[][] by) {
        double scale = (b - a) / n, wide = Math.Max(scale, 1), reach = (lanczos ? 3 : 2) * wide;
        from = new int[n]; by = new int[n][];
        for (int i = 0; i < n; i++) {
            double at = a + (i + 0.5) * scale, sum = 0;
            int lo = (int)Math.Floor(at - reach + 0.5), hi = (int)Math.Floor(at + reach + 0.5);
            double[] k = new double[hi - lo];
            for (int x = 0; x < k.Length; x++) { k[x] = Kernel((x + lo - at + 0.5) / wide, lanczos); sum += k[x]; }
            from[i] = lo; by[i] = new int[k.Length];
            for (int x = 0; x < k.Length; x++) { double v = k[x] / sum * (1 << 22); by[i][x] = (int)(v < 0 ? v - 0.5 : v + 0.5); }
        }
    }
    static double Kernel(double x, bool lanczos) {
        if (lanczos) return x >= -3 && x < 3 ? Sinc(x) * Sinc(x / 3) : 0;
        x = Math.Abs(x);
        if (x < 1) return (1.5 * x - 2.5) * x * x + 1;
        return x < 2 ? ((-0.5 * x + 2.5) * x - 4) * x + 2 : 0;
    }
    static double Sinc(double x) { if (x == 0) return 1; x *= Math.PI; return Math.Sin(x) / x; }
}
"@

# ---- what he is made of ----------------------------------------------------------

$CellW = 96
$CellH = 106
# He stands about 76 px tall at 1x, and the petting strip draws him 750.
$Unit = 76 / 750
$Columns = 12

# The strips: how many poses across and down, and how big he is drawn beside the
# petting strip, measured off his head and the boombox.
$Strips = [ordered]@{
    idle    = @{ file = "idle";    across = 5; down = 1; zoom = 0.40 }
    sleep   = @{ file = "sleep";   across = 2; down = 1; zoom = 1.10 }
    dance   = @{ file = "dance-2"; across = 6; down = 4; zoom = 0.335 }
    walk    = @{ file = "walk";    across = 8; down = 1; zoom = 0.25 }
    startle = @{ file = "startle"; across = 2; down = 1; zoom = 0.93 }
    pet     = @{ file = "pet";     across = 2; down = 1; zoom = 1.00 }
    carry   = @{ file = "carry";   across = 2; down = 1; zoom = 0.70 }
}

# The dance, by the quarter of a beat: a row is a bar, a group is a beat, and what
# is first in a group lands on the beat. A pose is held by naming it again, and
# "m" is him mirrored, the boombox staying where it is.
$PerBeat = 4
$Routine = -split "
    0  0  0  0    1  1  2  2    1m 1m 2m 2m   1  1  3  3
    4  5  5  5    6  6  6  6    7  7  8  8    7m 7m 8m 8m
    9  9  10 11   12 13 14 15   12 13 14 15   12 13 14 15
    16 16 16 16   17 17 17 17   18 18 18 18   19 19 20 20
    21 21 21 21   20 20 19 19   22 22 22 22   23 23 23 23
"
$Poses = @($Routine | Select-Object -Unique)

# What each state plays, by its own poses. Idle: he stands; glances aside; the
# gull looks away, he blinks, and it looks back.
$Plays = [ordered]@{
    idle    = @{ frames = @(0) * 26 + @(4) * 9 + @(0) * 18 + @(1) * 7 + @(2) * 2 + @(3) * 12 + @(2) * 2 + @(1) * 6 + @(0) * 6
                 timing = '"fps": 8, "loop": true' }
    sleep   = @{ frames = 0, 1; timing = '"fps": 1, "loop": true' }
    dance   = @{ frames = @($Routine | ForEach-Object { [Array]::IndexOf($Poses, $_) })
                 timing = '"syncTo": "beat", "framesPerBeat": ' + $PerBeat }
    walk    = @{ frames = 0..7; timing = '"fps": 7, "loop": true' }
    startle = @{ frames = 0, 1; timing = '"fps": 12, "loop": false, "then": "idle"' }
    pet     = @{ frames = @(0) * 3 + @(1) * 9; timing = '"fps": 8, "loop": false, "then": "idle"' }
    carry   = @{ frames = 0, 1; timing = '"fps": 4, "loop": true' }
}

# ---- cut the poses ---------------------------------------------------------------

function Get-Poses([string]$state) {
    $s = $Strips[$state]
    $im = [Pic]::Load((Join-Path $In "$($s.file).png"))
    $w = $im.W / $s.across
    $h = $im.H / $s.down
    if ($state -ne "dance") {
        for ($i = 0; $i -lt $s.across; $i++) { , $im.Cut($i * $w, 0, $w, $h) }
        return
    }
    # A cell of the dance is 333 1/3 px wide, so it is cut on the third: on whole
    # pixels the boombox shivers. And one drawing of the boombox, the one with no
    # gull on it, is laid under every pose, below where her feet come.
    $pose = { param($n) $x = ($n % 6) * $w; $y = [Math]::Floor($n / 6) * $h; , $im.Part($x, $y, $x + 333, $y + 266, 333, 266, $false) }
    $box = (& $pose 5).Cut(0, 200, 100, 66)
    $his = 111    # he is always right of this, the boombox and the gull left of it
    foreach ($p in $Poses) {
        $c = & $pose ([int]$p.TrimEnd("m"))
        $c.Put($box, 0, 200)
        if ($p.EndsWith("m")) {
            $him = $c.Cut($his, 0, 325 - $his, 266).Mirrored()
            $c.Put((New-Object Pic (333 - $his), 266), $his, 0)
            $c.Put($him, $his, 0)
        }
        , $c
    }
}

$cells = [ordered]@{}
foreach ($state in $Strips.Keys) {
    $zoom = $Strips[$state].zoom
    $scale = $Unit / $zoom
    $w = $CellW / $scale
    $h = $CellH / $scale
    $figs = @(Get-Poses $state)
    $jacket = ($figs | ForEach-Object { $_.Jacket() } | Measure-Object -Average).Average
    $floor = ($figs | ForEach-Object { $_.Drawn()[3] } | Measure-Object -Maximum).Maximum + 1
    $cells[$state] = @()
    foreach ($f in $figs) {
        $d = $f.Drawn()
        # Across: his jacket a little left of the middle, steady through a strip,
        # since the boombox is on his right. Down: the strip's own ground.
        $mid = $jacket + 25 * $zoom
        $ground = $floor
        switch ($state) {
            "sleep" { $mid = 499; if ($f.ClearPaper(655, 525, 815, 565) -lt 1000) { throw "sleep: no white under the handle to clear; is this the same strip?" } }
            # The strip's own places, so the boombox on the floor stays put.
            "dance" { $mid = 166.5; $ground = 256 }
            # A jump stands on its lowest foot: the app lifts him.
            "startle" { $mid = ($d[0] + $d[2]) / 2; $ground = $d[3] + 1 }
            # Held by the hood: the pointer is at the top of the cell.
            "carry" { $mid = $jacket; $ground = 743 }
        }
        $x = $mid - $w / 2
        $y = $ground - $h
        if ($d[0] -lt $x - 0.5 -or $d[2] -gt $x + $w + 0.5 -or $d[1] -lt $y - 0.5) { throw "$state $($cells[$state].Count) does not fit its cell" }
        $cells[$state] += , @(1, 2 | ForEach-Object { , $f.Part($x, $y, $x + $w, $y + $h, $CellW * $_, $CellH * $_, $true) })
    }
}

# ---- the sheets and the manifest -------------------------------------------------

$first = @{}
$rows = 0
foreach ($state in $cells.Keys) { $first[$state] = $rows * $Columns; $rows += [Math]::Ceiling($cells[$state].Count / $Columns) }

New-Item -ItemType Directory -Force $Out | Out-Null
foreach ($k in 1, 2) {
    $sheet = New-Object Pic ($Columns * $CellW * $k), ($rows * $CellH * $k)
    foreach ($state in $cells.Keys) {
        for ($i = 0; $i -lt $cells[$state].Count; $i++) {
            $at = $first[$state] + $i
            $sheet.Put($cells[$state][$i][$k - 1], ($at % $Columns) * $CellW * $k, [Math]::Floor($at / $Columns) * $CellH * $k)
        }
    }
    $file = @("sheet.png", "sheet@2x.png")[$k - 1]
    $sheet.Save((Join-Path $Out $file))
    Write-Host ("{0} {1}x{2}" -f $file, $sheet.W, $sheet.H)
}

$states = foreach ($state in $Plays.Keys) {
    $n = @($Plays[$state].frames | ForEach-Object { $first[$state] + $_ }) -join ", "
    '    "{0}": {{ "frames": [{1}], {2} }}' -f $state, $n, $Plays[$state].timing
}
$json = @"
{
  "format": "hp-companion/1",
  "name": "Cap'n Capy",
  "sprite": "sheet.png",
  "frameSize": [$CellW, $CellH],
  "anchor": [$($CellW / 2), $($CellH - 1)],
  "palette": "fixed",
  "states": {
$($states -join ",`n")
  },
  "walkPxPerSec": 48,
  "defaultCount": 1
}

"@ -replace "`r`n", "`n"
[System.IO.File]::WriteAllText((Join-Path $Out "companion.json"), $json, (New-Object System.Text.UTF8Encoding $false))
Write-Host ("companion.json: " + (($cells.Keys | ForEach-Object { "$_ $($cells[$_].Count)" }) -join ", "))
