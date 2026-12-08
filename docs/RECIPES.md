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

The shape is made clay at once, as the first stroke does.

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
| `path` | points on the model, each `[x, y, z]` **in the scene's space**, projected to the screen through the camera. Or `screen`: points of the view, each `[across, down]` from 0 to 1. One of the two |
| `pressure` | a number from 0 to 1 for each point, or one number for all. Eased between the points. Turns the pen on for this stroke and every stroke after it (a stroke with no `pressure` then presses at 1) |
| `step` | points of the screen the pointer moves a frame (6 unless said) |
| `invert` | Alt held: Draw digs, Paint rubs colour off |
| `trim` | `true` or `false`: Flatten's and Scrape's Trim for this stroke, a flat facet cut to the plane under the start of the stroke (the window's own if left out, and it stays as set for the strokes after) |
| `object` | the object to work on |
| `allow_miss` | the first point may be off the clay (a Grab that begins on it is fine without) |

The pointer rests on the first point for a frame, presses, goes along the path a frame at a time and lets go: the real stroke, undo step and all. The run checks the points first. The first
point has to be on the clay as the camera sees it, or the stroke would never begin, so the step fails and says so. Later points that are off the clay, or hidden behind other clay (the point is on the
model but the camera sees something nearer), are noted on the step's line. A stroke that begins and changes nothing is noted too.

`paint` is a stroke with the Paint brush (colour is for scripts and agents, and is not in the window): it needs `"colour": "#rrggbb"` (or `"#rgb"`, or `[red, green, blue]`).
`face_set` is a stroke with the Face set brush: it needs `"set": <number from 1>` (with `invert` it takes the clay out of any set). Both take the other fields of a stroke.

### `lids`: fit lids to an eye

`{ "step": "lids", "eye": "eye_l", "object": "head", "clearance": 0.06, "reach": 0.3 }`: **Fit lids to eye**. The object is the clay the eye sits in, and `eye` another object
(a `primitive` of shape `eye`, usually, placed in the head's socket). `clearance` and `reach` are the panel's sliders, shares of the eye's radius. It fails if nothing of the object is inside the eye or too near it.

### `fur`: one clump of hair

`{ "step": "fur", "path": [[0.1, 1.9, 0.3], [0.1, 1.6, 0.7]], "radius": 0.08, "lift": 0.2, "blend": false }`: the Tube tool with the **Clump of hair** button's settings (a lens profile that comes to a point at its end,
laid on the clay, joined to the model), the pen drawn along `path` (two points or more, on the model, in scene space), then **Make it clay**. `radius` is the Radius slider's, a share of the scene's size: 0.08 unless said, a tuft
a twelfth of the model across at its root (the Tube's own 0.03 is a scratch on a creature). `lift` is the Lift slider's, how far the curve sits above the clay in radii:
0.2 unless said, so most of the lens (a quarter of its radius thick) stands above the clay and its underside joins into it; 0 half buries it.
Every point must be on the clay and in view, as the pen's press and drag follow the clay. Keep the path clear of the Tube panel (it stands at the top right of the view while the tool is in hand).

### `save`, `bake`

`{ "step": "save", "path": "out/creature.barro" }` writes the project (File > Save as).

`{ "step": "bake", "path": "out/creature", "triangles": 3000, "side": 1024, "unit": "m", "min_triangles": 300 }` is **File > Export > For baking**: `out/creature_low.glb` and `out/creature_high.glb`, a low and a high that
Umber's bake matches by part name (see **Game export pair** in `docs/ROADMAP.md`). The choices are the dialog's own starting ones, except what is said here: `triangles` (the low is the high thinned to about that many in all) or
`quads` (a quad retopology of that many quads for each object; not both), `side` (512, 1024, 2048 or 4096, the UV map's size), `explode` (move the parts apart). The parts are the objects, or each face set of each object when
the model has face sets.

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
- Hold a brush still, or stroke on the far side of the model: the camera has to see the points. Turn it with a `camera` step between strokes.
- Anything Barro asks a question about (the dialog that asks whether to drop levels, a painted model's keep or drop): a recipe works on clay from its own shapes, and a question that comes up is a failed step.

## Where it is in the code

`src/recipe.rs` reads and checks the file (and has the tests); `src/app/recipe_play.rs` plays it (`BARRO_RECIPE` is read in `main.rs`, the events go in through `raw_input_hook` as the bench's do);
`scripts/recipes/example.json` and `scripts/captures/recipe.sh` are the example and the capture.
