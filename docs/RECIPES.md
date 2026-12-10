# Recipes: driving Barro from a file

A recipe is a file of steps that Barro plays, then exits. It is for an agent or a script that sculpts with no hands: make some shapes, join them, remesh,
sculpt and paint along paths, save the project, write the pair of files for baking. Nothing is done a second way for it. The window runs as it always does,
and a driver in its frame loop (the bench's pattern, `src/bench.rs`) presses, moves and lets go of the pointer with a pen's pressures, a frame at a time,
and calls the same methods the menus and panels call. Before the next step it waits for every worker the last one started (the remesh, the merge, the
card taking the new mesh).

```bash
barro --recipe scripts/recipes/example.json
BARRO_RECIPE=scripts/recipes/example.json barro
```

It needs a window and a card, like any run of Barro. To keep it off the desktop, run it on the hidden display (`scripts/capture.sh`, which also takes
pictures along the way and exits with Barro's own exit code):

```bash
BIN=target/release/barro OUT=target/recipes scripts/capture.sh scripts/captures/recipe.sh --recipe scripts/recipes/example.json
```

A run keeps its preferences and recovery copies in a scratch folder of its own (unless `BARRO_CONFIG_DIR` or `BARRO_RECOVERY_DIR` is set), takes none of
yours (keys, layout, pen curves, brush settings), checks for no update and listens to no Blender, so the same recipe does the same on any machine.
The view shows the clay without the face sets' tint, so paint is seen as it is (the sets are still made, and exported). `BARRO_RECIPE_HOLD=1` leaves
the window open on the finished model instead of closing it, for a picture (a capture's steps wait for the `recipe: finished` line, then shoot).

## What it prints

One line for each step that is done, and a last one:

```text
recipe: step 4/12 remesh: voxel 0.04: 41230 triangles (worker 380 ms) (1.9 s)
recipe: finished 12 steps in 31.0 s
```

When strokes under `allow_miss` left out points that were off the clay, a line before the last adds them up and names the steps, so a recipe that
misses more than it should is seen without reading every step's line:

```text
recipe: 5 points off the clay skipped (allow_miss) in 2 strokes: step 5: 3 of 40, step 9: 2 of 8
```

A step that can't be done stops the run. It prints the step's number and kind and why to standard error, and Barro exits with 1:

```text
recipe: step 6 of 12 (stroke) failed: the path's first point isn't on the clay as the camera sees it, so the stroke would never begin
```

A recipe that can't be read (not JSON, an unknown step, a missing field, an object named that isn't there by then) is refused before any window opens, with
the same step number, and Barro exits with 2. Every step is checked before the first is played. A step that takes more than `timeout` seconds
(600 unless the recipe says) is given up on.

## The file

It is JSON, with two kindnesses for people who write it by hand: `//` and `/* */` comments, and a comma left after the last item. It is an object with a
`steps` list (and, if wanted, `"timeout": <seconds one step may take>`), or just the list. Each step is an object whose `"step"` says what it is, with the
fields below. A field a step doesn't know is an error, so a misspelt `radus` is found, not ignored. `"note"` may be added to any step and is ignored.

```json
{
  "steps": [
    { "step": "primitive", "shape": "sphere", "name": "body", "radius": 1.0 },
    { "step": "primitive", "shape": "sphere", "name": "head", "radius": 0.75, "position": [0, 1.2, 0.2] },
    { "step": "merge", "objects": ["body", "head"], "name": "creature" },
    { "step": "remesh", "voxel": 0.04, "keep_sharp": true },
    { "step": "camera", "yaw": 0, "pitch": 5, "frame": "scene" },
    { "step": "stroke", "tool": "inflate", "radius": 45, "strength": 0.5, "path": [[-0.45, 1.0, 0.766], [-0.35, 0.95, 0.814]] },
    { "step": "paint", "colour": "#e8a96a", "radius": 40, "path": [[-0.3, 1.5, 0.8185], [0.3, 1.5, 0.8185]] },
    { "step": "save", "path": "out/creature.barro" },
    { "step": "bake", "path": "out/creature", "triangles": 3000 }
  ]
}
```

`scripts/recipes/example.json` is a fuller one. Paths of files are relative to where Barro was started, and their folders are made.

### Objects are found by name

A shape is called what its `name` says (the shape's own name if it has none, with ` 2`, ` 3` after it when that is taken). Later steps find objects by
that name (`object`, `objects`, `eye`). A merge leaves the first object, called what `name` says or what it was, and takes the others away. A step that
names an object that isn't there by then is refused when the recipe is read. A step with no `object` works on the one in hand: the last shape made, or
what the last `select` or merge left.

### `primitive`: a new object

Made the way the Add menu makes one, and standing where it says.

| field | meaning |
| --- | --- |
| `shape` | `sphere`, `rounded cube`, `capsule`, `cylinder`, `torus`, `plane`, `eye`, `cornea`, `blobs`, or a starter figure (`male`, `dog`...). Case, spaces and dashes don't matter |
| `name` | what the object is called |
| `mode` | `"add"` (beside what is there) or `"new"` (File > New: the scene is this shape). The first step of a recipe is `new` unless it says `add`, so the sphere Barro opens on goes |
| `position` | `[x, y, z]`, in scene units (0 by default) |
| `rotation` | `[x, y, z]` degrees, turned about X, then Y, then Z (Blender's XYZ Euler) |
| `scale` | one number: the object is this much bigger. A shape is made bigger or flatter by its own numbers below, so the clay stays in even triangles |
| `radius`, `size` `[across, up, deep]`, `rounding`, `thickness`, `caps` | the shape's sliders (the Add popover's), in the shape's own units |
| `level` | the sphere's icosphere level (5 by default, up to 9); `detail` is the quads along the longest side for the other shapes |
| `iris`, `pupil`, `dish`, `cap` | the eye's and the cornea's sliders. The Eye has the iris and pupil as face sets (1 sclera, 2 iris, 3 pupil) looking along +Z |
| `balls`, `blend` | **blobs** only. `balls` is the list of balls, up to 12, each `[x, y, z, radius]`, or `[x1, y1, z1, x2, y2, z2, radius]` for a capsule from one end to the other (radius 0.02 to 100). The numbers are in the shape's own units, before `position`, `rotation` and `scale`. Without `balls` the shape's own three are made. `blend` (0 to 20, 0.5 by default) is how wide the fillet is where two surfaces meet: 0 is a plain union. `detail` is the cells along the longest side, as the popover has it |

The shape is made clay at once, as the first stroke does. A blob's voxel is never more than half its smallest radius, so a ball much smaller than the rest is still drawn round, and `detail` gives way to that.

### `merge`

`{ "step": "merge", "objects": ["body", "head"], "name": "creature" }`: the objects are joined into one mesh (Ctrl+Shift+M), in the first. `name` is optional.

### `remesh`

`{ "step": "remesh", "voxel": 0.04, "keep_sharp": true, "object": "creature" }`: the voxel remesh (Remesh > Remesh now) at that cell size, in the object's own units. `keep_sharp` is the
menu's Keep sharp edges, which also turns the smooth angle on at 40 degrees if it is off, as it does in the window.

### `select`, `camera`

`{ "step": "select", "object": "head" }` makes an object the one in hand (the brushes work on it).

`{ "step": "camera", "yaw": 20, "pitch": 10, "frame": "scene", "zoom": 0.8 }`: `yaw` and `pitch` in degrees (yaw 0, pitch 0 looks down -Z from +Z; pitch is above the horizon),
`frame` is `"scene"` (all of it in view), `"object"` (the one in hand) or `"keep"`, `zoom` multiplies the distance after framing (under 1 comes closer), `ortho` is true or false.
A stroke's model points are projected through the camera as it is then, so aim it first. Adding a shape frames the whole scene, as it does in the window.
The step is done once the camera has finished moving (a swing to a snapped or saved view eases for a moment, and a stroke or `shot` after it must see the final view, so none starts until the camera is still).
The recipe's own camera step sets the view where it says at once, so in practice it is still the next frame.

### `stroke`, `paint`, `face_set`: a brush along a path

```json
{ "step": "stroke", "tool": "clay buildup", "radius": 40, "strength": 0.5,
  "path": [[0, 0, 1], [0.5, 0, 0.9]], "pressure": [0.3, 1.0] }
```

| field | meaning |
| --- | --- |
| `tool` | a brush's name, as the brush panel and `BARRO_TOOL` have it (`draw`, `clay`, `clay buildup`, `inflate`, `smooth`, `flatten`, `scrape`, `polish`, `pinch`, `dam standard`, `crease`, `seam`, `grab`, `elastic grab`, `snake hook`, `mask`, `paint`, `face set`, `history`, `stamp`). Case, spaces and dashes don't matter. The tools that draw an outline or a curve (`cut`, `tube`, `lathe`, `trace`, `rig`, `lines`) aren't strokes |
| `radius` | the ring's size in points of the screen, as the Size slider has it. Or `world_radius`: in model units, as with World on. One of the two |
| `strength` | 0 to 1 (the brush's own if left out) |
| `path` | points on the model, each `[x, y, z]` **in the scene's space**, projected to the screen through the camera. Or `screen`: points of the view, each `[across, down]` from 0 to 1. Or `surface`: points on the clay with no camera (see below). One of the three |
| `pressure` | a number from 0 to 1 for each point, or one number for all. Eased between the points. Turns the pen on for this stroke and every stroke after it (a stroke with no `pressure` then presses at 1) |
| `spacing` | points of the screen the pointer moves a frame (6 unless said, 0.5 to 200). It was called `step`, which is the key that says what a step is, so it could not be set: use `spacing` (the same in `paint`, `face_set` and `fur`) |
| `invert` | Alt held: Draw digs, Paint rubs colour off |
| `trim` | `true` or `false`: Flatten's and Scrape's Trim for this stroke, a flat facet cut to the plane under the start of the stroke (the window's own if left out, and it stays as set for the strokes after) |
| `object` | the object to work on |
| `allow_miss` | points that miss the clay no longer fail the step: they are left out and the stroke begins at the first point that is on the clay (see below) |

The pointer rests on the first point for a frame, presses, goes along the path a frame at a time and lets go: the real stroke, undo step and all. The run checks the points first. The first
point has to be on the clay as the camera sees it, or the stroke would never begin, so the step fails and says so. Later points that are off the clay, or hidden behind other clay (the point is on the
model but the camera sees something nearer), are noted on the step's line. A stroke that begins and changes nothing is noted too.

**`allow_miss`.** A long path with one bad point (a ray that slid off the edge of the model) need not stop the run. With `"allow_miss": true` a point of a `path` or `screen` that finds no clay
under the pen, or a `path` point that is out of the view altogether, is left out, and the pointer goes straight on from the point before it to the one after (a `pressure` list drops the same
points' numbers). The stroke begins at the first point that is on the clay. The step's line says how many were left out: `(3 of 41 points off the clay, skipped)`. Points hidden behind other clay
are still noted and kept. If none of the points is on the clay the step still fails. Without `allow_miss` the old strictness stays: the first point must be on the clay, and later misses are
only noted.

### A path given on the surface: `surface`

A `stroke`, `paint` or `face_set` step may give its path on the clay itself instead of through the screen, for an agent that has already worked out where the points are (a ray-cast
outside Barro, say) and doesn't want the camera to have to see them:

```json
{ "step": "paint", "colour": "#cc5533", "world_radius": 0.06, "strength": 0.8,
  "surface": [[0.10, 0.52, 0.80, 0.1, 0.2, 0.97], [0.25, 0.50, 0.77]], "pressure": [0.4, 1.0] }
```

Each point is `[x, y, z]` or `[x, y, z, nx, ny, nz]`, in the scene's space, on or near the model. The step needs no `camera` step and the points may be on the far side, behind other clay, or off
the view: nothing is projected. It does not press a pointer either. Barro goes along the line through the points, lays a dab every share of the radius that the brush spaces its dabs by in the
window (the same gap), puts each on the nearest clay, and applies the brush there through the brush's own code, as one stroke and one undo step, with the symmetry, auto masks and Trim as set.
A few dabs a frame, so a long path takes a moment.

- **Size.** `world_radius` is required, in model units (the object's own, as with World on). `radius` (points of the screen) means nothing without a view, so giving it with `surface` fails the step
  when the recipe is read, and says so. `spacing` is points of the screen too, so it fails the same way. `strength`, `pressure` (one for each point, eased along the line), `invert` and `trim`
  work as in any stroke.
- **The normal** is optional. With it, a point looks first at the clay that faces that way, so a thin part (an ear, a wing, a fin) is taken from the side it was aimed at and not from the
  nearer other side of it. Between two points that both have normals the normal is eased too.
- **Near the model.** A point has to be within `world_radius` of the clay (nearer than the brush could touch). A point further off fails the step, naming it and how far it is; with `allow_miss`
  it is left out (noted on the line) and the line goes on to the next. The dabs between points are put on the nearest clay however far the line strays.
- **Sculpting brushes** follow the clay as the strokes before them in the same step moved it: each dab is put where the clay now is, along the way it faced, as the pointer would find it.
- **Which brushes.** All the brushes of the list above except Grab, Elastic grab, Snake hook and Stamp, which take hold under the pointer and drag along the screen (they need `path` or `screen`).
  `fur` has no `surface` form (it draws a curve with the Tube tool from the pen, which needs the camera).
- **A path of at most 20000 dabs** (a speck of a radius along a long line fails, and says how many it would take).
- The step's line is `N dabs along M points`.

`paint` is a stroke with the Paint brush (colour is for scripts and agents, and is not in the window): it needs `"colour": "#rrggbb"` (or `"#rgb"`, or `[red, green, blue]`).
`face_set` is a stroke with the Face set brush: it needs `"set": <number from 1>` (with `invert` it takes the clay out of any set). Both take the other fields of a stroke.

### `fill`: colour a whole region at once

```json
{ "step": "fill", "colour": "#e8a96a", "object": "creature" }
{ "step": "fill", "colour": "#202020", "face_set": 3 }
{ "step": "fill", "colour": "#fff", "face_set": [2, 5], "strength": 0.5 }
{ "step": "fill", "colour": "#cc3333", "mask": true }
{ "step": "fill", "colour": "#f4e6cc", "feather": 0.025, "shape": { "ellipse": { "centre": [0, -0.35, 1], "radii": [0.55, 0.5] } } }
{ "step": "fill", "channel": "g", "shape": { "cap": { "point": [0, 0, 0], "normal": [0, 1, 0], "offset": 1.8 } }, "feather": 0.025 }
```

Colours a region in one go, a stroke's worth of paint with no strokes (390 strokes over 12 cameras become a handful of steps), as one undo step. It is the Paint bar's **Fill** (the same code) with
the region chosen by the step:

| field | meaning |
| --- | --- |
| `colour` | `"#rrggbb"`, `"#rgb"` or `[red, green, blue]`; `color` works too |
| `object` | the object to fill (the one in hand if left out) |
| `face_set` | a set's number, or a list of them: every point of a triangle in one of the sets (0 is the clay in no set). A point on the border of two sets is in both, so it takes whichever fills last. A set the object doesn't have fails the step and lists the sets it has |
| `mask` | `true`: where the mask is, **weighted by it** (a half-masked point takes half the way to the colour). `"outside"`: where it isn't (what the mask leaves free), which is exactly what the window's Fill does. An object with no mask fails the step |
| `shape` | a designed shape, as the region (below) |
| `feather` | with a `shape`: the width of its soft edge, in scene units (0, a hard edge, if left out) |
| `channel` | `"r"`, `"g"` or `"b"` (`"red"` and so on work): write only that channel, towards `value` (0 to 1, 1 if left out), with no `colour` (below) |
| `radial` | with a `channel`, in place of `value`: the channel is the distance from a line (below) |
| `angular` | with a `channel`, in place of `value`: the channel is noise round a line, an iris's fibres (below) |
| `strength` | 0 to 1 (1 if left out): how far each point goes towards the colour. 1 is the colour outright; 0.5 on bare clay is the colour at half the paint, on painted clay the half way between |

Give at most one of `face_set`, `mask` and `shape`. With none, **all of the object** is filled, whatever the mask says (the window's Fill leaves masked clay alone: use `"mask": "outside"` for that).
A fill by face set ignores the mask. The step's line says how many points changed, and a fill of what is already that colour says it changed none. Filling over paint blends as the brush does: the
colour moves each point towards itself by `strength`, and the amount of paint towards full.

#### `shape`: a region drawn on purpose

A colour made by a mask or a brush has the mask's ragged edge. A `shape` is a region drawn as a **signed distance field** (negative inside, 0 on the edge), asked of every point of the object, in the **scene's world space**
(the points after the object's own placement, so a shape stays where the picture is when the object is moved or scaled). A point's coverage is `1 - smoothstep(-feather/2, feather/2, distance)`, so the soft edge is the same
width all round, whatever the shape, and the point is painted by coverage times `strength` (like a face set's points, whatever the mask says). A `feather` of 0 is a hard edge.

**Units.** Every length (`centre`, `radii`, `point`, `offset`, `radius`, `min`, `max`, `smooth`, a wave's `height`, and the step's `feather`) is in **scene units**, the numbers a recipe's `position` and paths already use. What
a scene unit is in the world is the scene's unit (millimetres, unless the project says otherwise, and a bake's `unit` says what it is in the files): a recipe whose creature is built in metres (`"unit": "m"` when it bakes)
takes `"feather": 0.025` as 25 mm, and one built 3 units tall takes a feather to match (about one vertex spacing of the clay is a good edge). Nothing is scaled for you.

A shape is an object with one key naming it (and, on any of them, `mirror`; on a `union`, `smooth`):

| shape | fields |
| --- | --- |
| `ellipse` | seen along `view` (a direction, `[0, 0, 1]`, the front, if left out): the distance in the plane across the view to an ellipse at `centre` with `radii` `[across, up]`, turned `rotate` degrees (0 if left out). Across is X and up is Y for the front; for another view up is as near +Y as it gets (+Z when looking straight along Y). `facing` (-1 to 1, a hard gate): only where the surface's normal dotted with `view` is more than that, outside it elsewhere (0.15 keeps what looks at the viewer, and leaves the cheek's far side and the back alone). The distance is an approximation (as the script's `ell2`): exact on the edge, squashed a little off it |
| `cap` | the part beyond a plane through `point` with `normal`: the distance is `offset - (p - point) . normal`, so the part more than `offset` along the normal is inside. `wave` `{ "height": 0.02, "frequency": 6, "along": [1, 1, 0] }` makes the line wobble: it moves up to `height` either way, as `height * cos(frequency * (p . along))` (`along` is `[1, 1, 0]`, x + y, if left out) |
| `sphere` | `centre`, `radius` |
| `ring` | `point`, `axis`, `inner` (0 if left out: a rod), `outer`: the band between two distances from the line through `point` along `axis`, endless along it (an iris's ring, whatever the eye's depth) |
| `box` | `min`, `max`: the two opposite corners (axis-aligned, in the scene) |
| `union` | a list of shapes: inside any of them. `smooth` (0 if left out) is a smooth minimum as wide as that, so two blobs flow into one shape |
| `intersect` | a list of shapes: inside all of them |
| `subtract` | `[a, b]`: `a` with `b` cut out of it |
| `mirror` | `"x"`, `"y"` or `"z"`, with any of the above: the point's coordinate on that axis is made positive (about 0 in the scene) before it is asked, so one cheek, ear or paw makes both. A `facing` is mirrored with it |

Boxes and caps are the way to limit a shape in space (the script gates a cap with a box such as "|x| > 0.4 and y > 1.1": `intersect` a cap with `{ "box": ... }` or a mirrored `cap`). `facing` is a hard gate on the
normal, so use it for "the front, not the back" and let the shape's own edge draw the line.

The muzzle (two cheek lobes mirrored and a chin, flowing into one shape) and an eye's catchlight, from the creature's colour:

```json
{ "step": "fill", "object": "creature", "colour": "#f4e6cc", "feather": 0.025, "shape": {
    "union": [
      { "ellipse": { "centre": [0.2, 0.02, 0.5], "radii": [0.27, 0.22], "rotate": 0, "view": [0, 0, 1], "facing": 0.15 }, "mirror": "x" },
      { "ellipse": { "centre": [0, -0.12, 0.5], "radii": [0.22, 0.16], "view": [0, 0, 1] } }
    ], "smooth": 0.08 } }
{ "step": "fill", "object": "eye_l", "channel": "b", "feather": 0.025, "shape": { "ellipse": { "centre": [0.35, 0.675, 1.0], "radii": [0.035, 0.035] } } }
```

A shape is read when the recipe is read, and a mistake names its place, as in: step 7 (fill): `shape`.union[1].ellipse: unknown field `radi`.

#### `channel` and `radial`: three masks in the three channels

Umber reads the model's red, green and blue as three separate masks, so a `channel` fill writes **one channel and leaves the other two**: it is taken a share of the way (coverage times `strength`) towards `value` (0 to 1, 1 if
left out), and the point comes out fully painted. A channel is mask data, not colour: `value` and `radial` are the numbers the exported `COLOR_0` holds
(linear, as glTF has it), so a `value` of 0.85 reads 0.85 in the file. A `colour` stays sRGB, as a colour picker gives it, and is turned to linear on export. The channel is worked on as the file shows it, so bare clay reads white (all three at 1): **fill the object `#000000` first** for a mask that is 0 where nothing is written.
A channel fill takes `shape`, `face_set` or `mask` as its region like any other (or none, all of the object), and is one undo step.

`radial` gives each point its own value in place of `value`: `{ "point": [0.42, 0.6, 1.0], "axis": [0, 0, 1], "radius": 0.3 }` is the distance from the line through `point` along `axis`, over `radius`, held between 0 on the
line and 1 at `radius` and beyond (`"invert": true` is 1 on the line and 0 at `radius`). It is how an eye's pupil and iris are drawn as true circles from the high poly. The field is written only where the region says, so
limit it to the front of the eye with a `shape` (the back keeps what it had, black after the first fill):

```json
{ "step": "fill", "object": "eye_l", "colour": "#000000" }
{ "step": "fill", "object": "eye_l", "channel": "r", "feather": 0.01, "shape": { "cap": { "point": [0, 0, 1.0], "normal": [0, 0, 1] } },
  "radial": { "point": [0.42, 0.6, 1.0], "axis": [0, 0, 1], "radius": 0.3, "invert": true } }
```

`angular` gives each point a value from the angle round a line: `{ "point": [0.42, 0.6, 1.0], "axis": [0, 0, 1], "count": 23, "seed": 4 }` is smooth noise
round the turn, `count` bumps a turn (2 to 1000) with a finer layer of twice as many over them, between 0 and 1, the same every run for the same `seed` (0 if
left out; another seed is another pattern, so the two eyes can differ). It is the same all along the axis and out from it, so limit it to the iris with a
`shape`: a `ring` takes the iris's inner and outer radii as they are, from the eye's axis, wherever along it the iris sits. The ring goes through the back
of the eye too, so a `cap` keeps it to the front, and the feather fades it in and out at the iris's edges:

```json
{ "step": "fill", "object": "eye_l", "channel": "g", "value": 0 }
{ "step": "fill", "object": "eye_l", "channel": "g", "feather": 0.02,
  "shape": { "intersect": [ { "ring": { "point": [0.42, 0.6, 1.0], "axis": [0, 0, 1], "inner": 0.1, "outer": 0.18 } }, { "cap": { "point": [0, 0, 1.0], "normal": [0, 0, 1] } } ] },
  "angular": { "point": [0.42, 0.6, 1.0], "axis": [0, 0, 1], "count": 23, "seed": 4 } }
```

`scripts/recipes/shapes.json` plays a small creature with a muzzle, a belly, wavy-cut tips, a sphere cut by a box and an eye, for a picture.

### `lids`: fit lids to an eye

`{ "step": "lids", "eye": "eye_l", "object": "head", "clearance": 0.06, "reach": 0.3 }`: **Fit lids to eye**. The object is the clay the eye sits in, and `eye` another object
(a `primitive` of shape `eye`, usually, placed in the head's socket). `clearance` and `reach` are the panel's sliders, shares of the eye's radius. It fails if nothing of the object is inside the eye or too near it.

On its own this pushes the clay inside the eye out to a shell at the clearance and blends it back over the reach, which on a bulging cartoon eye leaves a thin step round the eyeball's widest point. Give an `upper` or a `lower` lid (or both) and the step becomes real skin instead:

`{ "step": "lids", "eye": "eye_l", "object": "creature", "upper": { "cover": 0.35, "rim": 0.08 }, "lower": { "cover": 0.2, "rim": 0.06 }, "tilt": 5 }`

- `cover`: how far down the eyeball the upper lid comes (up, for the lower), as a share of the eye's radius from its top (or bottom), above 0 and up to 1 (1 reaches the eyeball's middle). The edge is a smooth almond, deepest in the middle of the lid, and the two lids' edges meet at the eye's two corners.
- `rim`: the lid's thickness and the roundness of its lip, a share of the eye's radius (0 to 0.3, 0.08 if left out; about 0.06 to 0.1 reads as a lid). The skin lies that far out from the eyeball (and the `clearance` more), and its edge is a half round that turns the skin back under itself, the underside resting on the eyeball at the `clearance`, so the lip hugs the ball. On a mesh whose points are further apart than the rim is thick the lid is made 1.2 spacings thick instead (see below).
- `tilt`: degrees (-60 to 60) that the lids' edges are turned about the way the eye looks, counter-clockwise seen from in front, so a positive tilt raises the eye's +X corner (the creature's left eye's outer corner; use the opposite sign on the other eye). It needs an `upper` or a `lower`.
- `reach` is the radius of a fillet that rolls the face into the skin, all the way round the eye, so the lids run into the cheek with no step and none at the corners.

The lids are laid about the face's normal at the eye (found from the clay within 1.6 radii of the eye's middle, as the sheet's thinnest direction), so an eye on the side of a round head, which looks straight ahead while the skin round it faces out, still gets a level fillet all round; the eye's own up (its +Y, turned with it if the eye is rotated) says which way is the top, and the eye's own look is used if there is too little clay to tell or the face is more than 60 degrees from it. The clay is not pushed out the shortest way (which can only reach the ball's widest ring) but wrapped round the eye: the sheet of face round it is laid along the fillet, over the ball to the lid's edge, without stretching along that line. The edge is a closed lip, a half round of the skin's thickness (drawn out a little along the skin where the mesh is too coarse to show it, see below): the skin bends over its top, round the tip, and back under itself, and the clay beyond the edge is the lid's underside, lying on the ball at the clearance and going back under the lid for two thicknesses before it drops into the ball out of sight, so there is no step, shelf or second ridge past the lip, and what shows through the gap under it from a low angle is a clean underside. Where a deep lid needs more skin than there is between the fillet and half a radius from the eye's axis, the sheet is stretched along that stretch rather than torn thin from the few points near the middle; clay behind that, in the open part of the eye, is left where it is, hidden by the ball. It needs clay to wrap within about 1.4 radii of the eye's middle. The fit then uses the mesh's own joins to lay the edge cleanly: the skin's last row (any skin with a neighbour past the edge) is held to a line just short of the lid's tip, and the first clay past the edge to one just beyond it, so the edge is one smooth curve of points however the points happened to fall, the points of the sheet are spread evenly (Taubin steps, 10 pairs, feathered out at the band's edge, with masked clay held) and each one's distance from the edge is evened out between the two rows, so the rows behind the lip lie evenly spaced from it, and the last few rows are smoothed a little. The mesh's spacing is measured (the mean edge length about the eye) and a lid is never thinner than 1.2 spacings, with its rolled edge drawn out along the skin to at least 2 spacings: a lip thinner than the points are apart, such as 8% of an eye of 0.3 on a voxel of 0.025 (about one triangle), cannot be shown, and used to come out torn, notched or doubled; so on a coarse mesh the lip is a little thicker than asked, and on a fine one it is as asked. With neither `upper` nor `lower` the step is the plain fit above, unchanged.

### `fur`: one clump of hair

`{ "step": "fur", "path": [[0.1, 1.9, 0.3], [0.1, 1.6, 0.7]], "radius": 0.08, "lift": 0.2, "taper": 1.0, "blend": false }`: the Tube tool with the **Clump of hair** button's settings (a lens profile that comes to a point at its end,
laid on the clay, joined to the model), the pen drawn along `path` (two points or more, on the model, in scene space), then **Make it clay**. `taper` is the Taper slider's, 0 to 1: 1 unless said (the button's), narrowing to a point;
0 keeps the clump as thick all along. `spacing` is as in a stroke. `radius` is the Radius slider's, a share of the scene's size: 0.08 unless said, a tuft
a twelfth of the model across at its root (the Tube's own 0.03 is a scratch on a creature). `lift` is the Lift slider's, how far the curve sits above the clay in radii:
0.2 unless said, so most of the lens (a quarter of its radius thick) stands above the clay and its underside joins into it; 0 half buries it.
Every point must be on the clay and in view, as the pen's press and drag follow the clay. Keep the path clear of the Tube panel (it stands at the top right of the view while the tool is in hand).

### `face_sets`: clear them or merge them

```json
{ "step": "face_sets", "do": "clear" }
{ "step": "face_sets", "do": "merge", "sets": [2, 3], "into": 1, "object": "head" }
```

Works on the sets of `object` (the one in hand if left out), as one undo step. Not to be mistaken for `face_set`, the stroke with the Face set brush.
`"do": "clear"` is the Face sets menu's **Clear all**: every triangle out of its set (nothing to do when none is in one, which is noted, not an error). `"do": "merge"` moves every triangle of the sets in `sets`
into the set `into`: the menu has no merge, so this is a step of the recipe's own (it makes the same change the menu's operations make, `faceset::merge`). `into` may be 0, which takes them out of their sets (plain clay).
It fails if none of `sets` has a triangle in it, and says which sets the object has. A set can't be in `sets` and be `into` as well. The brush's current set becomes `into`.

### `open`: a project from a file

`{ "step": "open", "path": "out/creature.barro" }` is **File > Open**: the file replaces the scene, and the step waits until it has loaded (the objects, levels, paint and sets it holds). Whatever was in the scene is dropped
without the question about unsaved work, since a recipe's scene is its own. Later steps name the file's own objects, which can't be known when the recipe is read, so names are taken on trust until a primitive that makes a new
scene; one that isn't there is a failed step. A file that isn't there, or that Barro can't read, fails the step.

### `wait`, `shot`

`{ "step": "wait", "seconds": 1.5 }` or `{ "step": "wait", "frames": 30 }` (one of the two): lets the window run. Every step already waits for what it started, so this is for a pause a picture or a person wants.
`seconds` has to be shorter than the recipe's `timeout`.

`{ "step": "shot", "path": "out/front.png", "width": 1024 }` writes a PNG of the view: the clay as the view draws it (the camera, the look, the paint) and nothing else, no panels, ring or gizmo, in the same way the
small picture saved inside a `.barro` file is made, only wider. `width` is pixels across (1024 unless said, 64 to 4096) and the height follows the view's shape. A shot waits like any step for the window to be quiet and the camera to be
still, then asks the card for the picture, so it shows the model after the step before it, with every stroke in. A `camera` step and a `shot` for each view makes a turntable of a creature.

### `save`, `bake`

`{ "step": "save", "path": "out/creature.barro" }` writes the project (File > Save as).

`{ "step": "bake", "path": "out/creature", "triangles": 3000, "side": 1024, "unit": "m", "min_triangles": 300 }` is **File > Export > For baking**: `out/creature_low.glb` and `out/creature_high.glb`, a low and a high that
Umber's bake matches by part name (see **Game export pair** in `docs/ROADMAP.md`). The choices are the dialog's own starting ones, except what is said here: `triangles` (the low is the high thinned to about that many in all) or
`quads` (a quad retopology of that many quads for each object; not both), `side` (512, 1024, 2048 or 4096, the UV map's size), `islands` (about how many UV islands the low is cut into in all, 10 unless said: a creature comes out in about that many, laid flat with the front in one piece and the seams round the back and underside, and a part that is its own object or face set gets at least one; 0 is the old many small planar charts), `explode` (move the parts apart). The parts are each face set of each object when the model has face sets (the dialog's default), or the objects.
**How `islands` is counted.** It is a target for the whole bake (all the parts share it, each getting a share by its area), not a promise. Each separate object, face set and seam-line region gets at least one island whatever the target is, since a chart never crosses those. Past that, a chart that will not lie flat within a stretch of 2 (a tube, a bulb, a hand or foot, an ear) is cut in two until each piece does, so a body with limbs and bulges comes out above the target by about an island for each; a smooth body comes out at it (10 for the creature's plain body). Sharp features cost more: before, a cone (a lid's socket, a tuft of fur) was chopped into wedges and a ring into two strips, and the pieces then could not join back; now a cone or a ring is slit open inside its chart and stays one island, and a small leftover that will not join a neighbour all the way along hangs off it by a hinge (the rest of their border a slit). The creature of the research-and-development recipe (a body with two lids and five fur tufts, a target of 10) came out in 47 islands for the body and 59 in all, 33 and 41 now, and the same body with neither lids nor fur in 10 (the lids alone bring it to 24 and the fur alone to 25, the two together to 33, so a lid costs about 7 islands on its own and a tuft about 3). A model with tunnels through it (the body has four, by its Euler number, and so does its top-level mesh) needs a cut for each, which shows as more islands. To get fewer, ask for fewer features of that kind (a lid without a deep socket), or accept the count: the islands the unwrap makes are laid flat within a stretch of 2, and a lower target does not loosen that.
`"split": "objects"` makes the parts the objects only, whatever face sets they have (the dialog's **A part is: an object**); `"split": "face_sets"` is the default, said out loud (a model with no sets has the objects for parts either way).

**Size.** The files are glTF, so in metres, and by default one scene unit is what the scene's unit says (millimetres unless the project says otherwise, the same as File > Export > glTF and the size the
view shows): a creature modelled 3 units tall comes out 3 mm tall, which a game engine shows as a speck. Say what the numbers mean instead with `"unit": "m"` (one scene unit is one metre; also `"cm"`, `"mm"`, `"in"`),
or give the height you want with `"height": 1.2` (metres, from the model's lowest point to its highest; the model is scaled to it). Give one, not both. Both files get the same one, so the bake matches them. When the
model comes out under 2 cm or over 200 m tall the run says so in its log.

**Triangle budget.** `triangles` is shared out among the objects by the size of their highs, but no object gets fewer than `min_triangles` (200 unless said; with face sets as parts, that many for each set the object has),
so a pupil or a tooth keeps a shape and the big parts share what is left (the total stays as near `triangles` as the floors allow; if they cost more than it, the log says so). `"budgets": { "eye_l": 400, "eye_r": 400 }`
gives the named objects exactly that many (matched in any case), taken out of the total first. With `quads`, `budgets` are quads for those objects in place of `quads`, and `min_triangles` has no meaning (every object already gets `quads`).
A `budgets` count is at least 24, and a name no object has is noted in the log.

## What a recipe can't do

- Place an object with a non-uniform scale (no object has one in Barro): make the shape the size and proportion it should be (`size`, `radius`), then use `scale` for all-round.
- Hold a brush still, or stroke through the screen on the far side of the model: a `path` has to be seen by the camera (turn it with a `camera` step between strokes), or give the path as a `surface`, which needs no view.
- Anything Barro asks a question about (the dialog that asks whether to drop levels, a painted model's keep or drop): a recipe works on clay from its own shapes, and a question that comes up is a failed step.

## Where it is in the code

`src/recipe.rs` reads and checks the file (and has the tests); `src/shapefield.rs` is the shapes' maths (distances, smooth union, feather, mirror, the radial and angular fields; pure, with tests) and `Region::Shape` / `Paint` are
played by `recipe_fill` in `src/app/recipe_play.rs`, which hands the coverage to `colour::fill_reach` (`Reach::Weights`) or `colour::fill_channel`; `src/app/recipe_play.rs` plays it (`BARRO_RECIPE` is read in `main.rs`, the events go in through `raw_input_hook` as the bench's do);
`scripts/recipes/example.json` and `scripts/captures/recipe.sh` are the example and the capture.
