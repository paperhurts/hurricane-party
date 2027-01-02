# hurricane-party — Making the art for a companion pack

How a list of poses becomes a sprite sheet the app can load, whether the frames come out of an image model or off a friend's desk. The pack format itself is in `purricane.md` (`hp-companion/1`); this is the part before it, and it applies to the captain as much as to the kittens.

---

## What the sheet has to be

- **One PNG, transparent background**, a grid of equal cells. `frameSize` is the cell: **64 x 64** for Wee Man and Señor Bones, which shows at 128 px beside 2x chrome, about the height of Main's clock. It need not be square, though the packer here and the app's own make only square ones: the captain, who dances beside a boombox, has 96 x 106 (D289, below). A bigger cell needs as much more room above a window to stand on it.
- **One row per state**, in the format's order: `idle`, `sleep`, `dance`, `walk`, `startle`, `pet`, `carry`. The sheet is **eight cells wide**, or as wide as its longest state when one has more poses, **up to 32** (D183). A frame's index is `row × width + column`, which in an eight-wide sheet is why the example manifest counts `0`, `8`, `16`, `24`, `32`, `40`, `48`; with a 20-pose dance the sheet is 20 wide and dance starts at `40`. The loader reads the width from the sheet itself. Thirty-two cells of 128 px, a 64 px companion's `@2x` twin, is 4096 px, the side the loader reads a sheet up to (its twin up to twice that), and that pixel cap, not a count of frames, is what keeps a pack from costing too much: a state's frame list is only cell indices, and each distinct cell is cut once however often it is listed, so the loader takes up to 1024 entries a state.
- **Feet on the cell's bottom edge**, character centred. `anchor` is that point; it is how a 106 px captain and a 64 px kitten both perch on a bond seam.
- The character's own colours, drawn in (`"palette": "fixed"`). Only a pack that wants to drift with the kaleidoscope's hue draws in greys for `"theme"`.
- **Every frame faces right.** The app mirrors him to walk left, and he keeps facing that way while he stands; dancing and asleep he is shown as drawn, so words in a speech bubble and a sleeper's z's belong there and read the right way round (D167).

Seven states, and the frames each one wants. Fewer is fine; a state with no frames falls back to `idle`, and `idle` is the only one the app refuses to go without. More is fine too, up to 32 a state: more ways to stand (each one a moment in idle, as the packer writes it), a longer dance, a walk with more in-betweens.

| State | Frames | What the frames are |
|---|---|---|
| `idle` | 2–4 | Standing. Frame 2 is a blink, frame 3 a small shift: an ear, the tail, the seagull looking the other way |
| `sleep` | 2 | Curled up; the second frame is the breath, one pixel taller |
| `dance` | 4 | Two bounce heights and a head-bob each way. These advance on the beat, so each frame must read as a *position*, not a motion blur, unless the dance is drawn as moves (below) |
| `walk` | 4 | The animator's four: contact (front foot down, back foot up), down (weight on it, body lowest), passing (legs together, body highest), up (pushing off) |
| `startle` | 2 | In the air with everything out, then the landing. The app shows the first for as long as he is off the ground and the last as he lands; one between them is never seen |
| `pet` | 2–3 | Eyes closed, leaning in; a heart or two |
| `carry` | 2 | Held up, limbs dangling, one frame kicking |

**A dance drawn as moves**, twelve frames or more with each one a little on from the last, wants several frames a beat, or a headspin is a slideshow. Pack it like any other, then add one line to the `dance` state in its `companion.json`: `"framesPerBeat": 4` beside `"syncTo": "beat"` (D288). Each beat then plays that many frames, 8 at the most, so a strip of 24 at 4 a beat is six beats long. Lay the strip out so that a pose worth landing on comes first in each group of that many; the count is a matter of taste, and more is faster. What is already imported is read again when the companion is next started. A player older than the field shows such a pack a frame a beat.

## The pipeline, whichever way the frames are made

**One image per pose, never one sheet.** An image model does not count pixels and does not keep eight frames the same size or on the same baseline; asked for a strip it returns eight slightly different capybaras at eight sizes. The reliable way is a single, large, centred pose per image, then a script to size and place them.

1. **Make each pose** as a square image, character centred, on a flat colour that appears nowhere on him (`#00FF00` green; his palette is brown, yellow, grey and white). Or, from a pencil: line art on white, scanned or photographed flat, colour filled without gradients.
2. **Key the background out**: `tools\keyout.ps1 -In pose.png -Out idle-0.png -Size 1024 -NoCrop`. It flood-fills in from the border, so a grey boombox on a green field survives, and it takes the green cast out of the outline pixels that were anti-aliased against the screen (`-Despill`, 3 px by default), which is what stops green dots appearing around him at sprite size. A model that can output a transparent PNG skips this step, though the flat green with keyout has given cleaner edges than the models' own transparency so far. `-NoCrop` keeps the canvas rather than cropping to the art: the poses were all drawn on the same square, and that is the only record of their size relative to each other. Cropped, every pose fills its square, the squat comes out as tall as the stand, and the packer's one factor has nothing left to keep.
3. **Name the frames** `<state>-<n>.png` in one folder: `idle-0.png`, `idle-1.png`, `walk-0.png` … `walk-3.png`.
4. **Pack them**: `tools\sheet.ps1 -In <folder> -Out <packdir> -Frame 64 -Name "Cap'n Capy" -Count 1`. It finds the tallest pose, scales every frame by that one factor (so a crouch does not grow to fill the cell), puts the feet on the bottom edge, and writes `sheet.png` plus a `companion.json` with every frame it placed. `idle-0` is the pose and each later idle frame is a moment in it: the loop holds the pose for eleven frames and plays the moment once, so at 4 fps he blinks every three seconds instead of half the time. A state takes up to 32 frames, and the sheet is as wide as the longest (eight cells at least, so a pack of eight or fewer a state comes out exactly as it did before D183). `-Count` is how many the app shows by default: 1 for a character like the captain, 2 (the default) for the kittens. The captain's first poses, in `design/sprites/captain/`, are the raw green-screen ones; keyed into `.sid\captain-keyed` with step 2 and packed with this step, they made the pack he shipped with until D289. The default filter averages the area each cell pixel covers, which comes out even across frames; `-Filter nearest` is only for pixel art drawn at the cell size or an integer multiple of it.
5. **Look at the sheet at 1x.** Sixty-four pixels is the truth; the 1024 px source is not. If a pose reads as a blob, the fix is in the drawing (thicker outline, fewer details, a bigger silhouette change between frames), not in the scaling.

**Wee Man, the first kitten** (`design/sprites/wee-man/sheet.png`, 2026-09-28), came back from ChatGPT as one sheet rather than one image per pose, and held together anyway: one tuxedo kitten at one size, on a transparent background, a row per action. It came as a WebP; it is kept as a PNG of the same pixels, because Windows' own WebP decoder drops the alpha and the tools here read through it. The rows are idle (sit, blink), sleep, grooming (sit, lick a paw, sit, look up), walk, dance (paw waves), startle (crouch, leap, puffed up), pet (the hand and a heart) and carry (held by the scruff). He ships as the second pack (D164), made from it in two steps:

1. **Cut it into poses**: `tools\cut-sheet.ps1 -In design\sprites\wee-man\sheet.png -Out .sid\wee-man-poses -Map "idle=0.0 0.1 2.1 2.3; sleep=1.0 1.1; dance=4.0 4.1 4.2 4.3; walk=3.0 3.1 3.2 3.3; startle=5.1 5.2; pet=6.0; carry=7.0 7.1"`. Each pose is its body and the marks beside it; `-Map` names them by row and place. The grooming frames become idle's moments (a blink, a lick, a look up), and startle takes the leap in the air and the puffed-up landing, since the companion shows startle's first frame in the air and its last on landing; the crouch is left out. The sleep z's, which stuck out past his side, move in over his head as one group, so they never make the sleep frame the widest pose and shrink every other. Without `-Map` it writes every pose as `row<r>-<n>.png` and prints the rows, to see which is which.
2. **Pack them**: `tools\sheet.ps1 -In .sid\wee-man-poses -Out skins\companions\wee-man -Frame 64 -Name "Wee Man" -Count 1 -Double -Centre mass`. One factor, as big as fits, the owner's call (*"make her bigger on both sizes!"*): his longest stride is the widest pose and carry, the hand and the dangling tail, the tallest, and he sits about 46 px tall at 1x, 92 at 2x. `-Centre mass` puts each pose's weight in the middle of the cell, nudged only as far as it must be to stay inside, so his tail swinging out or the hand reaching in never slides him sideways between frames.

**Señor Bones** (`design/sprites/senor-bones/sheet.png`, 2026-09-30) is a mariachi skeleton, in a red sombrero and a black charro suit, with his guitar. He came as one image-model sheet like Wee Man's, a row per action: seven standing poses (the stand, a blink, a strum and two sung verses), a seven-frame walk, six dance moves, then a jolt, a dizzy landing, a sit, a sleep and a pet. What was new is that the sheet has **no transparency, on a black ground**, and his suit is black with dark outlines: the case the keying above warns about. It keys anyway, at a tight tolerance, because the ground is almost exactly black and the suit is not quite. At looser settings the flood eats his trousers.

1. **Key the ground out, tightly**: `tools\keyout.ps1 -In design\sprites\senor-bones\sheet.png -Out .sid\bones\sheet-keyed.png -Size 1448 -SeedTol 6 -StepTol 4 -Despill 0 -NoCrop`. `-Size 1448` is the sheet's own width, so nothing is resampled. `-SeedTol 6` counts only near-perfect black as ground, `-StepTol 4` stops the flood at the first real edge, and `-Despill 0` since black has no cast to take out. What it leaves is a slightly chewed dark fringe, which averages away at 64 px. **Look at the keyed sheet on a bright ground before cutting**: a missing leg is the tolerance, not the art.
2. **Cut it into poses**: `tools\cut-sheet.ps1 -In .sid\bones\sheet-keyed.png -Out .sid\bones\poses -Map "idle=0.0 0.1 0.3 0.4 0.5; walk=1.0 1.1 1.2 1.3 1.4 1.5 1.6; dance=2.0 2.1 2.2 2.3 2.4 2.5; startle=3.0 3.1; carry=3.2; sleep=3.3; pet=3.4"`. Two of the first row's stands repeat the first and are left out. The sheet has no scruff pose, so **carry is the sit**: held up, he dangles with his legs out, which reads better in the air than a stand.
3. **Pack them**: `tools\sheet.ps1 -In .sid\bones\poses -Out skins\companions\senor-bones -Frame 64 -Name "Señor Bones" -Count 1 -Double -Centre mass`. The sleeper, lying across the cell with his sombrero, is the widest pose and sets the one factor (0.246). `-Centre mass` keeps his body still while notes, sparkles and the guitar neck come and go on either side.

**Cap'n Capy, redrawn** (`design/sprites/captain/smooth/`, 2027-01-02, D289), is the owner's: smooth strips rather than pixel art, on a transparent ground, a strip to a state. He is the one pack `sheet.ps1` does not make. Every strip was drawn at a zoom of its own, where the packer wants one scale for all; his cell is taller than it is wide; and his dance is a routine, with poses held and mirrored. So he has a script of his own, which needs nothing keyed or cut first:

    powershell -NoProfile -ExecutionPolicy Bypass -File tools\captain-sheet.ps1

What to know before changing it or bringing him another strip:

- **The zooms were measured**, off the boombox and his head, with the petting strip as 1. A new strip needs the same done before it goes in, or he grows and shrinks as he goes from one state to the next.
- **The dance is written by the quarter of a beat** (`$Routine`), four to a group, what is first in a group landing on the beat. A strip of key poses, like `dance-2.png`, wants them held; one drawn as a long motion, like `dance.png`, which he does not use, plays straight through. Keep it to whole bars, sixteen to a row.
- **A strip whose width does not divide by its poses is cut on the fraction.** `dance-2.png` is six poses in 2000 px, and cut on whole pixels the boombox shivers from pose to pose. Its boombox is also one drawing laid under every pose, for the same reason.
- **Asleep, the gap under the boombox's handle came filled with white**, and the script clears it. Look for that in any strip with a handle, a chair or a crooked arm.

## Prompting an image model for the frames

Two rules do most of the work: **the prompt never changes except for one sentence**, and **every pose is generated with the approved idle frame attached as the reference**. Models that take a reference image (a character reference, an edit-with-image mode, a seed) hold the character steady; without one, each image reinvents him.

The fixed part, worded for a 64-cell:

> Pixel art sprite of the attached character, exactly the same character, same proportions, same colours, same outfit: a capybara in a yellow storm jacket with a boombox on his shoulder and a seagull standing on his head. Chunky 16-bit pixel art, 2-pixel dark outline, flat colours, no gradients, no anti-aliasing. Full body, side view facing right, feet on the ground line at the bottom, centred, filling the frame. Solid bright green background (#00FF00), no shadow, no ground, no text, no border, nothing else in the image. Square.

Then one sentence for the pose, swapped per frame:

- `idle-0`: standing still, relaxed, eyes open.
- `idle-1`: identical to the previous image with the eyes closed for a blink.
- `walk-0`: mid-step, contact pose: front foot planted forward, back foot lifting off.
- `walk-1`: down pose: weight on the front foot, body at its lowest.
- `walk-2`: passing pose: legs together under the body, body at its highest.
- `walk-3`: up pose: pushing off the back foot, front leg swinging forward.
- `dance-0` … `dance-3`: bouncing to music, body low / body high with the head tilted left / body low / body high with the head tilted right.
- `sleep-0`: curled up asleep on the ground, eyes closed, seagull asleep too.
- `startle-1`: leaping straight up, startled, all four legs out, seagull flapping.
- `pet-0`: eyes closed, leaning into a hand, content, one small heart above.
- `carry-0`: held up from above by the scruff, legs dangling, unimpressed.

What to expect, and what to do about it:

- **Scale drifts** between images even with a reference. `sheet.ps1` normalises on the tallest frame, so a slightly smaller walk frame is harmless; a pose that came out at half size will lose detail. Regenerate it rather than accept it. The first sixteen captain frames kept their canvas heights within a few percent of each other, and the walk's down frame was drawn lowest and its passing frame highest, so the drawn scale is worth keeping; that is what `-NoCrop` is for.
- **Facing flips.** Say "facing right" every time, and mirror in the script's input folder if one still comes out wrong; the app walks him both ways by flipping, so only one facing is drawn.
- **"Pixel art" is a look, not a resolution.** The model draws big fake pixels at 1024. That is exactly what you want: the downscale to 64 snaps them to real ones. Ask for a pixel look even if the final art will be smoothed, because it forces the simple silhouettes that survive 64 px.
- **Frames that get blockier one to the next are the packer, not the model.** The model draws at roughly 10 px per fake pixel, and a 64-cell samples one pixel per 15 of source, so nearest-neighbour keeps or drops whole fake pixels by where the grid happens to fall, differently in every frame. Measured on the first three idles: the sources were all within a pixel of the same grid while the packed frames climbed from fine to chunky. The packer's default filter averages instead, which is even across frames. If the pixel look is wanted back, it comes from the drawing (ask for a coarser grid), not from the filter.
- **The seagull is the tell.** If he is missing or has moved to the shoulder, the model has lost the reference; reattach it and regenerate before doing more frames.
- **Do not ask for two frames in one image**, not even a before/after. See the first rule above.
- **A near-identical frame (the blink, the breath) is an edit, not a generation.** A fresh generation from the reference moves the boombox, the arm and the seagull a little every time, and at 64 px two "idle" frames that differ that much read as a jump, not a blink. Use the model's edit mode on the approved frame ("close the eyes; change nothing else") so everything but the change is carried over pixel for pixel.
- **Branch the chat from the approved idle for every new pose.** A long chat accumulates drift; each pose started from the same message starts from the same captain. Found the first time he went off the rails on idle.
- **A pose described as a small change comes back as idle.** Asked for "body high with the head tilted left", the model returned the reference standing straight, twice. The tilt has to be the whole sentence, and an edit of the idle frame does it more reliably than a generation.
- **The seagull grows.** On the first walk and dance frames he came back half again as large as on the idle, the same within a state and different between states, so a loop that crosses into idle pops. Compare him against the idle before accepting a state's first frame.
- **Carry comes with a hand** unless told otherwise, and in the app the cursor is the hand. Say the grip is off the top of the frame; a jacket stretched to the top edge reads as the pinch point at sprite size.

A friend with a pencil follows the same list with the same poses and skips the prompt. Line art on white, one pose per sheet of paper, photographed flat: `keyout.ps1` handles white as well as green.

## A pixel-art bot, at native size

The second way, tried after the first dance frames came back uneven (D158): a tool that draws true pixel art at 64 x 64 rather than a painting to be shrunk. It is set up once with the instructions below and then given one short action prompt per request, with the reference image attached. Nothing in the instructions is about the captain: the bot measures whatever reference it is given and holds every frame to it within a pixel, so the kittens use the same text. Rule 4, the size lock, is the one the first dance frames broke.

The captain's reference is his idle frame cut from the sheet with every pixel made fully opaque or fully transparent (64 x 64, and an exact 8x copy at 512 x 512 for tools that want a bigger picture). **What came back, and how it went in (2026-09-28, D159).** The owner ran the instructions through Cursor twice. Both sets came back as crisp pixel art, but large (about 4 image pixels per art pixel), facing left, and with the figure a hair short of opaque. Neither was 64 px. The size lock mostly held: measured by the seagull, the one rigid part, the disco set drifted up to 5% between frames and the break set was drawn at one scale. So a set goes in as ready cells:

1. Split a strip into its figures at the gaps between them.
2. Mirror each figure to face right, as every frame of his does; the app mirrors him itself when he walks left.
3. Make every pixel fully opaque or fully transparent.
4. Even out any drift using the seagull's white area; a pose change is not drift, so the bounce stays.
5. Scale the whole set by one factor, so its standing pose is as tall as his standing frames (63 rows), and check the widest pose still fits.
6. Box-filter down to 64 px, feet on the bottom row, each pose centred on its own width.
7. Save the results as `design/sprites/captain/cells/<state>-<n>.png`, and pack with `sheet.ps1 -Cells design\sprites\captain\cells`, which places a ready cell pixel for pixel and leaves every other state as it was.

The break dance (toprock, drop, sweep, freeze) was his dance until he was redrawn (D289). The disco set (fist pump, tuck, point, tuck) is kept beside it as `cells/disco-*.png`, which the packer ignores, and the bot's originals for both are in `design/sprites/captain/pixel/`.

**At 2x (D160).** Beside 2x chrome a 64 px companion is 128 px, and the captain's frames doubled came out soft, because they were shrunk paintings to begin with. So a pack carries `sheet@2x.png` too, packed at 128 px from the same sources: `sheet.ps1 ... -Double -Cells2x design\sprites\captain\cells@2x`. The painted states are re-shrunk from their 1024 px keyed poses at twice the factor, and a set of ready cells needs 128 px twins in `cells@2x/` under the same names, made from the bot's originals with the geometry above doubled. There is no 3x sheet and none is needed: past 2x he is smoothed up from this one (D238), which beside a true 192 px sheet from the same sources is hard to tell apart. The whole command that made that captain, from the repo root:

    powershell -NoProfile -ExecutionPolicy Bypass -File tools\sheet.ps1 -In .sid\captain-keyed -Cells design\sprites\captain\cells -Double -Cells2x design\sprites\captain\cells@2x -Out skins\companions\captain -Frame 64 -Name "Cap'n Capy" -Count 1

### The instructions, set once

```markdown
You make animation frames for small desktop characters ("companions"). Each request gives you a REFERENCE image of the subject (its approved standing pose) and an ACTION to animate. The frames drop straight into a game-style sprite sheet, so the technical rules below are strict. When a rule and the action conflict, keep the rule and say what you changed.

## Canvas and grid
1. Each frame is its own PNG, exactly 64 x 64 pixels, RGBA, transparent background. One pose per file. Never put several frames in one image.
2. True pixel art at native size: 1 image pixel = 1 sprite pixel. If you cannot output 64 x 64, output 512 x 512 where every sprite pixel is an exact 8 x 8 block of one colour, aligned to the 8 px grid, with no detail smaller than a block.
3. Every pixel is fully opaque (alpha 255) or fully transparent (alpha 0). No semi-transparent pixels, no anti-aliasing, no soft edges, no glow, no drop shadow, no ground shadow, no background, no floor line.

## Scale and placement (the most important rules)
4. The subject is the SAME SIZE in every frame as in the reference. Before drawing, measure the reference in pixels: overall height, body width, head width and height, and the size and position of each prop and accessory. Hold every one of those within 1 pixel in every frame. Poses change; the character does not grow, shrink, get slimmer or get chunkier. Never rescale the subject to make a pose fit.
5. The ground is the bottom row (row 63). Feet, or whatever touches the ground, rest on row 63 in every frame, unless the action leaves the ground (a hop, a jump, being lifted); then the lowest point is as many rows above 63 as the action needs, and say so.
6. Keep the subject horizontally where it is in the reference: its body over the same columns. The contact point between the feet stays within 2 columns of the reference's.
7. Everything fits inside 64 x 64 at the locked scale. If a pose would poke out (arms straight up, legs kicked wide), choose a version of the move that fits, such as a bent arm or a lower kick. Never crop the head, and never shrink the subject to make room.
8. Face the same way as the reference in every frame. Never mirror. (The app mirrors the sprite itself when the character walks the other way.)

## Outline, colour and shading
9. A 1 pixel outline around the whole silhouette, in the reference's darkest outline colour (a dark brown or near-black, whichever the reference uses). The outline is closed, 1 pixel everywhere (never doubled), and follows the new pose. Interior lines are 1 pixel where the reference has them, and nowhere new.
10. Use only the reference's colours. Pick its palette (at most 16 colours) before drawing and use those exact values. No new hues, no gradients, no dithering, no noise or texture.
11. Shading: per material, a base, one shadow and one highlight, as the reference does, with light from the same side as the reference.

## The character stays the character
12. Every detail matches the reference in every frame: clothing, stripes, pockets, markings, eyes, props and accessories, at the same size and in the same place relative to the body. A prop stays in the same hand or on the same shoulder unless the action says to move it. A small animal riding on the subject keeps its size and stays on.
13. Nothing new: no motion lines, speed lines, smears, sweat drops, music notes, sparkles, text or sound effects, unless the action asks for one (a pet may show one small heart; a sleep may show a "z").
14. Each frame reads as a clear position at 64 px, not a blur between two. Consecutive frames must differ visibly in silhouette; if two frames would look the same at 64 px, exaggerate the difference.

## Frames and timing
15. Make the number of frames the action asks for (default 4), in playing order. For a looping action, the last frame leads naturally back into the first.
16. For a beat-synced action such as a dance, each frame is a key pose held on one beat: alternate low and high body positions so the bounce shows, and change the head or the arms every frame.
17. For a small change such as a blink or a breath, change only that and leave every other pixel identical to the reference.

## Names and delivery
18. Name the files `<state>-<n>.png`, numbered from 0 in playing order, where `<state>` is the word the action gives (for example `dance-0.png` to `dance-3.png`).

## Check every frame before returning it
- 64 x 64 (or an exact 8x grid at 512 x 512), transparent background, alpha only 0 or 255.
- Laid over the reference: head, body and props are within 1 pixel of the reference's size; the ground contact is on row 63 (or where the action says); the body is over the same columns.
- Only the reference's colours; a 1 pixel closed outline.
- Nothing cropped at the edges; nothing added that the action did not ask for.
Redo any frame that fails, then return the files and one line per frame saying what the pose is.
```

### The action prompts, one per request

```markdown
## dance (the one to redo first)
State: dance. 4 frames, a beat-synced loop, feet on row 63 in all four.
- 0: knees bent, whole body 3 px lower than the reference, head level, prop steady.
- 1: full height, head tilted left, free arm out to the side.
- 2: knees bent, body 3 px lower, head level, free arm across the body.
- 3: full height, head tilted right, free arm up at shoulder height (bent, within the canvas).

## break dance (a dance variant)
State: dance. 4 frames, beat-synced, poses that fit 64 x 64 at the locked scale.
- 0: toprock: standing, one foot stepping across the other, arms crossed at the chest.
- 1: drop: crouched low on both feet, one hand touching the ground.
- 2: floor step: crouched, one leg sweeping out to the side, hand on the ground.
- 3: freeze: one hand on the ground, body tilted, legs bent up, head the right way up. The lowest point of the hand and feet is on row 63.

## walk
State: walk. 4 frames, looping, facing the reference's way.
- 0: contact: front foot planted forward, back foot lifting off.
- 1: down: weight on the front foot, body 1 px lower than the reference.
- 2: passing: legs together under the body, body 1 px higher than the reference.
- 3: up: pushing off the back foot, front leg swinging forward.

## idle
State: idle. 2 frames. 0: the reference exactly. 1: identical, with the eyes closed for a blink.

## sleep
State: sleep. 2 frames, looping. 0: curled up asleep on the ground, eyes closed; a rider sleeps too. 1: identical except the body is 1 px taller for the breath in, and one small "z" above the head.

## startle
State: startle. 2 frames, played once. 0: leaping straight up, everything out, eyes wide; the lowest point 6 px above row 63. 1: landing: knees bent, feet on row 63.

## pet
State: pet. 1 frame: eyes closed, leaning into an unseen hand from above, content, one small heart above the head.

## carry
State: carry. 2 frames, looping. The subject is lifted from above by the scruff: the top of the figure touches row 0, and the feet dangle clear of the ground. 0: limbs hanging, unimpressed. 1: legs kicking. No hand drawn; the mouse pointer is the hand.
```

## Painting one by hand (D163)

For a person with a pixel editor rather than a bot: **Paint a companion…** in Settings writes a template into a new folder. `sheet.png` is this page's sheet, blank: 2048 x 448, thirty-two 64 px cells across, one row per state (D183; it was eight across, 512 x 448, until then). Most rows want two to four; the rest of the row is room for more poses. `guide.png` is the same size with the rows named, the cells numbered and marked off in eights, each row's name again at cells 9, 17 and 25 for a painter zoomed in far along a row, the suggested number of cells shaded, and the ground line (each cell's row 63) and the middle (x = 32) marked; it goes under the painting as a layer and is never read. In Aseprite: open `sheet.png`, set the grid to 64 x 64 and snap to it, add `guide.png` with Layer > New > New Reference Layer from File, and draw at 1:1.

The rules are this page's: face right, feet on row 63, centred, a transparent background. The frames are counted, not declared: a row's frames are its painted cells from the left, so a row is painted left to right with no gap, only idle is required, and an empty row falls back to idle. Import companion… on the folder's `companion.json` does the rest (`src-tauri/src/painted.rs`): the manifest with the format's timings, the sheet laid out as wide as its longest row (eight cells at least, as `sheet.ps1` lays one out), and the `@2x` twin by doubling each pixel. A sheet painted at twice the size, 4096 x 896, is taken too, and then the 1x is made from it by halving. The height says which size it was painted at, and the width can be any whole number of cells up to 32, so a template written before D183, eight cells across and perhaps half painted, still imports, and comes out as it always did.

## Bringing frames or an Aseprite export (D165)

**Import companion…** packs frames in the app, by this page's rules, so neither script is needed to make a companion of your own:

- **A folder of frames**: name them `<state>-<n>.png` (`idle-0.png`, `idle-1.png`, `walk-0.png` …), one pose each on transparency, and pick any one of them. A frame is any size up to 4096 x 4096 pixels' worth (D165), and the set comes to no more than 256 megapixels between its frames (D207): room for every frame a set can hold, seven states of 32, keyed at this page's 1024 px, or for 61 frames at 2048 px. A set past that is refused at once, with nothing decoded; key or export it smaller (`keyout.ps1 -Size 512`). An Aseprite export's frames are added up the same way, from the rectangles in its data. The companion is named after the folder.
- **An Aseprite export**: File > Export Sprite Sheet, with JSON Data ticked (Hash or Array) and Tags listed, and one tag per state named `idle`, `walk`, `dance`, `sleep`, `startle`, `pet` or `carry`. Pick the `.json`; its sheet is read from beside it. A tag with another name is left out; a reverse tag plays reversed. A frame with nothing drawn in it is left out too, so a tag not drawn yet falls back to idle; only idle needs something drawn. The companion is named after the `.json`.

Either way each pose is cut to what is drawn, one factor sizes them all so the tallest and widest fit the 64 px cell, and each pose's weight sits in the middle of its cell with its feet on the bottom edge, as `sheet.ps1 -Centre mass` does. Art drawn smaller than the cell is scaled up by a whole number and never stretched to fill it, so pixel art stays crisp: a 32 px kitten comes out 64 px at 1x and 128 at 2x. Idle's first frame is the pose and the rest its moments. A state takes up to 32 frames, and the sheet is as wide as the longest (D183). The timings are the format's; Aseprite's frame durations are not read. Where the pose sits on its canvas does not matter, since each is cut to what is drawn; what matters is drawing every frame at the same size.

### In Aseprite, from nothing

1. **New sprite**: File > New. Width and height 64 (or 32 for a smaller, quicker kitten), Color Mode RGBA, Background Transparent.
2. **Frames**: the timeline along the bottom has one column per frame. Frame > New Frame copies the current one, which is the quick way to animate: copy, then change a little. Seventeen frames make a whole companion: idle 2, walk 4, dance 4, sleep 2, startle 2, pet 1, carry 2. Turn on Onion Skin in the timeline to see the frame before faintly while drawing the next.
3. **Draw**: the Pencil (B) draws one pixel at a time and the Eraser (E) takes it away; pick colours from the palette on the left, and zoom with the mouse wheel. Face right, and draw every frame at the same size.
4. **Tags**: click the first frame's number in the timeline, Shift-click the last of a state's frames, then Frame > Tags > New Tag and name it `idle` (then `walk`, and so on). A tag shows as a coloured band above its frames. Enter plays the animation to check it.
5. **Save** the `.aseprite` (File > Save) to keep working on it later; its name becomes the companion's.
6. **Export**: File > Export Sprite Sheet. Under Output, tick Output File and JSON Data, and under JSON Data tick Tags. Export writes a `.png` and a `.json` beside the `.aseprite`. With Output File unticked Aseprite opens the sheet in a new tab instead of saving it and writes only the `.json`; the app then looks for the `.json`'s name as a `.png` beside it, so saving that tab there works too.
7. **Import**: in hurricane-party's Settings, Import companion…, and pick the `.json`.

## Not this: the chrome sheet

The Eyewall skin's sprite sheet (#3, D73) is a different job and a generator is the wrong tool for it. Those sprites are **shapes** at one and two pixels of stroke: title bar, buttons in their four states, slider tracks and thumbs, drawn as alpha masks the renderer tints from the palette and glows from `--accent`. The session produces it, derived from the CSS chrome that already ships so the look is the one already accepted (D90), from the rectangles `skin-manifest.md` fixes, and it goes under `skins/eyewall/`. Nobody draws it by hand; "hand-drawn" in #37 and D73 only ever meant committed PNGs rather than a build-time script. The companion is the one that gets to be an illustration.
