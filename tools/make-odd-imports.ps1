<#
    make-odd-imports.ps1 - build the odd files the importers are held to
    (D207), to try each one by hand.

      powershell -NoProfile -ExecutionPolicy Bypass -File tools\make-odd-imports.ps1

    An importer reads files a person was handed, so it is tried with files
    made to break it, and most of those cannot be made in a file manager: a
    zip entry named for a drive, a zip that lies about its sizes, a rectangle
    that wraps round. This writes one numbered folder for each of them and
    says what picking it should do.

    Writes into .sid\odd-imports\ (gitignored, never referenced by code),
    from the skin and the companion that ship. Run again, it replaces its own
    eight folders and nothing else.

    Nothing here does harm to the machine it is made on. The zip entry named
    for a drive holds a copy of Eyewall's own sheet, called
    hp-slip-probe.png. It names the drive this checkout is on, because a
    player run from the checkout has its working directory there (src-tauri,
    for a dev build), and that is where the file lands when an importer lets
    it out. Tried against a player whose working directory is on another
    drive, look for it in that drive's root.

    Windows PowerShell 5.1, System.Drawing and System.IO.Compression only.
#>
param(
    [string]$Out = ".sid\odd-imports"
)
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

# Every path is made whole here: .NET reads a relative path against the
# process's own directory, which is not the one PowerShell is in.
$repo = Split-Path -Parent $PSScriptRoot
if (-not [System.IO.Path]::IsPathRooted($Out)) { $Out = Join-Path $repo $Out }
$eyewall = Join-Path $repo "skins\eyewall"
$weeMan = Join-Path $repo "skins\companions\wee-man"
$utf8 = New-Object System.Text.UTF8Encoding $false

$folders = @(
    "1-odd-name", "2-refused-part-way", "3-neighbours", "4-rectangle",
    "5-count-first", "6-byte-order-mark", "7-declared-empty", "8-set-ceiling"
)
foreach ($f in $folders) {
    $old = Join-Path $Out $f
    if (Test-Path -LiteralPath $old) { Remove-Item -LiteralPath $old -Recurse -Force }
}

function New-Folder([string]$Path) {
    [System.IO.Directory]::CreateDirectory($Path) | Out-Null
    $Path
}

# A manifest's bytes under another name, so the copy can be told from the
# skin or the companion it was made from.
function Get-Renamed([string]$Path, [string]$Name) {
    $text = [System.IO.File]::ReadAllText($Path)
    $re = New-Object System.Text.RegularExpressions.Regex '"name"\s*:\s*"[^"]*"'
    if ($re.Matches($text).Count -ne 1) { throw "expected one name in ${Path}" }
    $renamed = $re.Replace($text, ('"name": "' + $Name + '"'), 1)
    return , $utf8.GetBytes($renamed)
}

# A clear PNG with one opaque block in it, which is a frame with something
# drawn on it.
function New-PngFile([string]$Path, [int]$Width, [int]$Height, [int[]]$Block) {
    $bmp = New-Object System.Drawing.Bitmap $Width, $Height
    try {
        $g = [System.Drawing.Graphics]::FromImage($bmp)
        try {
            $g.Clear([System.Drawing.Color]::Transparent)
            $brush = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(255, 200, 100, 50))
            $g.FillRectangle($brush, $Block[0], $Block[1], $Block[2], $Block[3])
            $brush.Dispose()
        } finally { $g.Dispose() }
        $bmp.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
    } finally { $bmp.Dispose() }
}

function New-Entry([string]$Name, [byte[]]$Bytes) {
    New-Object PSObject -Property @{ Name = $Name; Bytes = $Bytes }
}

# A zip holding these entries, in this order, under exactly these names.
function New-ZipFile([string]$Path, [object[]]$Entries) {
    New-Folder (Split-Path -Parent $Path) | Out-Null
    $file = [System.IO.File]::Create($Path)
    try {
        $zip = New-Object System.IO.Compression.ZipArchive $file, ([System.IO.Compression.ZipArchiveMode]::Create)
        try {
            foreach ($e in $Entries) {
                $entry = $zip.CreateEntry($e.Name, [System.IO.Compression.CompressionLevel]::Optimal)
                $s = $entry.Open()
                try { $s.Write($e.Bytes, 0, $e.Bytes.Length) } finally { $s.Dispose() }
            }
        } finally { $zip.Dispose() }
    } finally { $file.Dispose() }
}

# Rewrite a zip so that every entry is declared as unpacking to nothing, in
# its directory and in each file's own header. The data is left as it was.
function Set-DeclaredEmpty([string]$Path) {
    $b = [System.IO.File]::ReadAllBytes($Path)
    # A zip with no comment ends in its 22-byte end record, which says how
    # many entries the directory has and where it starts.
    $end = $b.Length - 22
    if ([BitConverter]::ToUInt32($b, $end) -ne 0x06054b50) { throw "no end record at the end of ${Path}" }
    $count = [BitConverter]::ToUInt16($b, $end + 10)
    $at = [int][BitConverter]::ToUInt32($b, $end + 16)
    for ($i = 0; $i -lt $count; $i++) {
        if ([BitConverter]::ToUInt32($b, $at) -ne 0x02014b50) { throw "no directory entry at $at in ${Path}" }
        $local = [int][BitConverter]::ToUInt32($b, $at + 42)
        if ([BitConverter]::ToUInt32($b, $local) -ne 0x04034b50) { throw "no file header at $local in ${Path}" }
        for ($k = 0; $k -lt 4; $k++) {
            $b[$at + 24 + $k] = 0
            $b[$local + 22 + $k] = 0
        }
        $at += 46 + [BitConverter]::ToUInt16($b, $at + 28) + [BitConverter]::ToUInt16($b, $at + 30) + [BitConverter]::ToUInt16($b, $at + 32)
    }
    [System.IO.File]::WriteAllBytes($Path, $b)
}

$chrome = [System.IO.File]::ReadAllBytes((Join-Path $eyewall "chrome.png"))
$chrome2x = [System.IO.File]::ReadAllBytes((Join-Path $eyewall "chrome@2x.png"))

# 1. A zip entry whose basename is a drive and a name. It climbs nowhere, so
#    a zip reader lets it by, and joined onto a folder it replaces the folder.
$drive = "C:"
try { $drive = Split-Path -Qualifier $repo } catch { }
New-ZipFile (Join-Path $Out "1-odd-name\storm-drive.zip") @(
    (New-Entry "storm-drive/manifest.json" (Get-Renamed (Join-Path $eyewall "manifest.json") "Storm Drive")),
    (New-Entry "storm-drive/${drive}hp-slip-probe.png" $chrome),
    (New-Entry "storm-drive/chrome.png" $chrome),
    (New-Entry "storm-drive/chrome@2x.png" $chrome2x)
)

# 2. A zipped skin refused part way: its manifest and its sheets come first,
#    then a file over the 8 MB a file may be. And the same skin mended.
$storm = @(
    (New-Entry "storm/manifest.json" (Get-Renamed (Join-Path $eyewall "manifest.json") "Storm")),
    (New-Entry "storm/chrome.png" $chrome),
    (New-Entry "storm/chrome@2x.png" $chrome2x)
)
$big = New-Object byte[] (9 * 1024 * 1024)
[Array]::Copy([byte[]](0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A), $big, 8)
New-ZipFile (Join-Path $Out "2-refused-part-way\storm.zip") ($storm + @(New-Entry "storm/screenshot.png" $big))
New-ZipFile (Join-Path $Out "2-refused-part-way\mended\storm.zip") $storm

# 3. A folder of frames with neighbours whose names are not ASCII, and are
#    the middle of a letter four bytes from their end. Built from character
#    codes, because this file is ASCII: a script with no byte-order mark is
#    read in the machine's own code page.
$dir = New-Folder (Join-Path $Out "3-neighbours\neighbours")
New-PngFile (Join-Path $dir "idle-0.png") 64 64 @(20, 8, 24, 56)
$cafe = "caf" + [char]0xE9 + ".md"
[System.IO.File]::WriteAllText((Join-Path $dir $cafe), "notes, not a frame`n", $utf8)
New-Folder (Join-Path $dir ([string][char]0x30DC + [char]0x30C4)) | Out-Null

# 4. An Aseprite export whose one frame starts at the largest number a
#    rectangle's corner can be, so that corner and width add up to 1.
$dir = New-Folder (Join-Path $Out "4-rectangle")
New-PngFile (Join-Path $dir "wrap.png") 64 16 @(4, 4, 8, 12)
$wrap = @'
{
 "frames": [{ "frame": { "x": 4294967295, "y": 0, "w": 2, "h": 1 } }],
 "meta": {
  "app": "https://www.aseprite.org/",
  "image": "wrap.png",
  "frameTags": [{ "name": "idle", "from": 0, "to": 0, "direction": "forward" }]
 }
}
'@
[System.IO.File]::WriteAllText((Join-Path $dir "wrap.json"), $wrap, $utf8)

# 5. Thirty-three walks, each as big as a frame may be: small files, and
#    64 MB apiece once they are decoded.
$dir = New-Folder (Join-Path $Out "5-count-first\walks")
New-PngFile (Join-Path $dir "idle-0.png") 64 64 @(20, 8, 24, 56)
New-PngFile (Join-Path $dir "walk-0.png") 4096 4096 @(0, 0, 8, 8)
foreach ($n in 1..32) {
    [System.IO.File]::Copy((Join-Path $dir "walk-0.png"), (Join-Path $dir "walk-$n.png"))
}

# 6. A finished pack whose companion.json was saved with a byte-order mark,
#    as Notepad has saved UTF-8.
$dir = New-Folder (Join-Path $Out "6-byte-order-mark\marked-man")
foreach ($f in @("sheet.png", "sheet@2x.png")) {
    [System.IO.File]::Copy((Join-Path $weeMan $f), (Join-Path $dir $f))
}
$mark = [byte[]](0xEF, 0xBB, 0xBF)
$named = Get-Renamed (Join-Path $weeMan "companion.json") "Marked Man"
[System.IO.File]::WriteAllBytes((Join-Path $dir "companion.json"), [byte[]]($mark + $named))

# 7. A zip that declares its files empty: five sheets of 7 MB, each inside
#    what a file may be, 35 MB together, and nothing by the zip's own account.
$liar = Join-Path $Out "7-declared-empty\liar.wsz"
$sheet = New-Object byte[] (7 * 1024 * 1024)
$sheet[0] = 0x42
$sheet[1] = 0x4D
New-ZipFile $liar @(0..4 | ForEach-Object { New-Entry "sheet$_.bmp" $sheet })
Set-DeclaredEmpty $liar
$read = [System.IO.Compression.ZipFile]::OpenRead($liar)
try {
    $told = ($read.Entries | Measure-Object -Property Length -Sum).Sum
} finally { $read.Dispose() }
if ($told -ne 0) { throw "liar.wsz still declares $told bytes" }

# 8. A set of frames that comes to more than a set may between them (256
#    megapixels, MAX_SET_PIXELS in src-tauri\src\frames.rs): an idle frame,
#    and sixteen walks that say they are 4096 px square and are nothing but
#    the saying of it. Each is the first 33 bytes of a PNG, its signature
#    and its header chunk; a set is added up from the first 24 bytes of each
#    file, so these are refused for what they come to and never decoded.
$dir = New-Folder (Join-Path $Out "8-set-ceiling\set")
New-PngFile (Join-Path $dir "idle-0.png") 64 64 @(20, 8, 24, 56)
$says = [byte[]](
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, # the signature
    0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, # a 13-byte chunk, IHDR
    0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x10, 0x00, # 4096 wide, 4096 high
    0x08, 0x06, 0x00, 0x00, 0x00,                   # 8 bits, RGBA, three zeros
    0x00, 0x00, 0x00, 0x00                          # a checksum nothing reads
)
if ($says.Length -ne 33) { throw "the header is $($says.Length) bytes, not 33" }
foreach ($n in 0..15) {
    [System.IO.File]::WriteAllBytes((Join-Path $dir "walk-$n.png"), $says)
}

# What was made, and what picking each should do. Library, Settings, then
# Import skin... or Import companion...
$rel = $Out
if ($Out.StartsWith($repo, [System.StringComparison]::OrdinalIgnoreCase)) {
    $rel = $Out.Substring($repo.Length).TrimStart('\')
}
@(
    "Made in $rel. In the library's Settings:"
    ""
    "1. Import skin: 1-odd-name\storm-drive.zip"
    "   Storm Drive is on. No hp-slip-probe.png in the player's working directory"
    "   (drive ${drive} src-tauri, for a dev build from this checkout). Discard."
    "2. Import skin: 2-refused-part-way\storm.zip"
    "   Refused: screenshot.png is 9437184 bytes. No storm in the skin list, then"
    "   or after Settings is closed and opened. Then 2-refused-part-way\mended\storm.zip"
    "   comes in as storm, not storm-2."
    "3. Import companion: 3-neighbours\neighbours\idle-0.png"
    "   neighbours comes in, and the player is still running."
    "4. Import companion: 4-rectangle\wrap.json"
    "   Refused: a frame in the Aseprite data lies outside its sheet."
    "5. Import companion: 5-count-first\walks\walk-0.png"
    "   Refused at once: walk has 33 frames; a state holds 32."
    "6. Import companion: 6-byte-order-mark\marked-man\companion.json"
    "   Marked Man comes in."
    "7. Import skin: 7-declared-empty\liar.wsz"
    "   Refused: more than 33554432 bytes unpacked. No liar folder in the app's"
    "   skins folder."
    "8. Import companion: 8-set-ceiling\set\idle-0.png"
    "   Refused at once: the frames come to more than 256 megapixels between"
    "   them. (Sixteen walks that say 4096 x 4096 and hold no picture.)"
    "9. No file to pick: after 2, keep storm, and in the app's skins folder copy"
    "   its folder beside it as storm - Copy. Open Settings again and pick"
    "   storm - Copy: the windows wear it, and nothing says it could not be worn."
)
