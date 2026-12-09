# Barro: roadmap and architecture

Barro is a digital sculpting tool in the vein of Nomad Sculpt and ZBrush: you start from a ball
of clay (or a model) and push, pull, smooth and carve it with a pen, up to millions of
triangles, then take it into Blender or a game engine. It's Umber's sister app and shares its
stack, its look and its lessons (`docs/LESSONS.md`).

## Starting decisions (carried over from Umber, confirmed)

- **Platforms:** Linux first (X11 and Wayland). Windows and macOS later.
- **Licence:** MIT, open source at https://github.com/schme16/barro. Only permissive dependencies (MIT, Apache, BSD, zlib, ISC,
  OFL fonts). No GPL code, no Autodesk FBX SDK.
- **Look:** Umber's Graphite layout and palette: a full-bleed view, floating rounded panels, one
  brass accent, neutral grey behind the model.
- **Priorities:** performance and ease of use above everything. Pen first, from 8" pen displays
  to big monitors. Huion tablets on X11 especially.
- **The bar:** it should feel like real clay. No hitches, no jargon, and your work is never at
  risk.

## Stack

| Concern | Choice | Why |
|---|---|---|
| Language | Rust | Speed, safety, one binary |
| GPU | wgpu 30 (Vulkan on Linux) | Same as Umber; compute shaders when brushes move to the GPU |
| UI | egui 0.37 via eframe | Same as Umber, its theme and widgets come across |
| Pen | `src/pen.rs` from Umber | XInput2 raw events on X11, octotablet on Wayland, the Pointer Input API on Windows, AppKit's tablet events on macOS |
| Threads | rayon | Brushes, normals and picking a page per core |
| Icon | resvg, from `assets/icon/*.svg` | One vector source; the window icon is drawn at start, never a committed raster |

## Code map

- `src/mesh.rs`: the mesh in spatial pages: median-split vertex order, adjacency, page bounds,
  picking
- `src/topo.rs`: dynamic topology: under each dab edges longer than the detail are split and much shorter ones collapsed, then
  edges turned for valence; empty slots (a vertex nothing uses, a triangle with a corner twice) are reused, so nothing is
  renumbered; GPU-free, with its own tests (see **Dynamic topology**)
- `src/tidy.rs`: a worked model put in order for the file: empty slots closed up, pages sorted tight again, every layer (mask,
  hidden bits, face sets) carried through the permutation; runs on the worker at a save and on an open of an unordered file
- `src/layout.rs`: the screen's layout for pen displays: the scale, which side the panels dock on (opposite the pen hand), compact (a rail of icons), large targets, and the `Dock` every panel asks for its place; `src/radial.rs`: the quick menu's ring (state machine, flick by direction, twelve places kept in `radial.json`); `src/app/quick.rs`: what a pick does and **View > Screen and pen** (see **Pen displays**)
- `src/brush.rs`: the brushes, strokes, the dirty set and the plain before picture of a stroke
- `src/gpubrush.rs` + `src/shaders/brush.wgsl`: the same brushes in compute for models of 16 million triangles and up (Draw, Clay, Inflate, Smooth, Flatten, Grab, Mask; tips, the mask, symmetry copies, Clay's height cap). The card holds the triangles and neighbour rows (sent a slice a frame) and works the pages a dab reaches a workgroup each, finds the reach from bounds it keeps itself, and makes the normals of the changed pages and of the points past them; the window reads changed pages back a few frames later without waiting (`Stroke::gpu_dab` sends a dab, `GpuBrush::frame` lands what came back into the plain copy and the stroke's before picture, so picking, undo and saving are unchanged). A stroke that can't run there runs on the processor, which is the reference: the `gpu_brush_` tests run both and compare
- `src/frameclock.rs`: the interval between the window's frames and the share of it a slice of work may take.
- `src/history.rs`: undo and redo (see **Undo** below): packed steps on a worker, a memory budget, and
  whole-mesh steps for topology changes, the timeline you scrub and the pin the History brush paints from
- `src/app/timeline.rs`: the History panel (steps, scrubber, the pins and which one the brush paints from) and the words it says over the view
- `src/recent.rs` + `src/app/recent.rs`: **File > Open recent** (see **Files** below): the list kept in `recent.json`, what a row shows read on a worker (`recent::peek`), the menu with its thumbnails, greyed rows and crosses
- `src/io/png.rs`, `src/io/deskthumb.rs`: a small PNG writer and reader (8-bit RGB and RGBA) for the project's picture, and the freedesktop thumbnail cache a save files a copy in
- `src/multires.rs`: subdivision levels: Loop or simple subdivision of the whole model, stepping between levels with the
  detail kept as offsets in each point's own frame, and cutting the stack down (see **Levels**); GPU-free, run on a worker
- `src/winding.rs`: the winding number of a mesh at a point, from a tree of dipoles; the remesh signs its field with it
  next to a hole
- `src/remesh.rs`: the voxel remesh: signed distance in a narrow band of blocks, surface nets (with an option that keeps sharp edges; rounded, a crease is fitted and held a small fillet off so it is even, not a sawtooth; a quad is
  cut along the diagonal that does not fold it), each new point's
  place on the old surface kept so the mask, the face sets (`faceset::carry_remesh`) and later colour can go across; GPU-free, on a worker
- `src/decimate.rs`: decimate: quadric error edge collapse that keeps sharp edges (creases, the rims of holes, the borders of
  face sets and of what's hidden), optionally holding the mask still or thinning only it; cut into regions for the cores and
  put back together; GPU-free, on a worker, and `decimate_copy` is the call for an exporter that wants a thinned copy
- `src/retopo.rs`, `src/retopofield.rs`: quad retopology (task 156): the model remade as quads at a target count, kept as pairs of triangles; fields on a hierarchy
  (`retopofield.rs`), then sites, cells, the dual mended into one surface, quads, settling (`retopo.rs`); GPU-free, on a worker; `quad_copy` and `QuadLow` are for the game export;
  `retopo::Quads` is the pairing kept with a mesh (`SculptMesh::quads`, task 161), saved as the `qpar` chunk, drawn as quads by the wireframe and written as quads to an `.obj`;
  `src/retopo_eye_tests.rs` is the test of the face sets of an eye's retopology (task 166)
- `src/cut.rs`: cutting along an outline drawn on the screen: the outline as a polygon (a line is a half plane cut to a
  polygon; self-crossings made into corners), every triangle it passes through split exactly, each crossing of a mesh edge
  one shared point so the pieces stay watertight, and each piece told inside from outside; GPU-free, a pass per symmetry copy
- `src/cap.rs`: capping a hole: the ring laid flat on its best-fit plane, ear clipping, Delaunay flips, and for the even option
  points inside it, relaxed; `src/cutparts.rs`: a whole trim, slice or split without a window (the parts, the rings, the caps);
  `src/cutspecks.rs`: for a cut of only what shows, the patches the silhouette's flipping picks out that are smaller than a speck on the screen, given back
- `src/boolean.rs`: join, subtract and intersect between two models, exactly (a tree of boxes finds the crossing pairs, whole-number
  tests tell how they cross, each triangle the seam goes through is split, regions are told inside or outside by the winding number);
  `src/boolcdt.rs`: one triangle split along its segments (points cut into the sides, constraints forced by turning edges, then
  Delaunay turns); `src/blend.rs`: the same three with a smooth minimum of the two signed distances, through the remesh's grid
- `src/cuttool.rs`: the Cut tool's choices, the outline while it's dragged and its rows in the panel and menu
- `src/extract.rs`: mask extract: the triangles masked from a level on, copied, pushed along smoothed normals by the thickness (out,
  in or half each way) and joined by a band of side triangles, as one closed shell with a face set each for the outside, inside and
  rim; GPU-free, on a worker
- `src/curve.rs`: a curve through points that each have a radius, a twist and a corner flag (centripetal Catmull-Rom, resampled an even
  step apart with the corners kept as samples), and rotation-minimising frames along it; `src/rings.rs`: surfaces made of rings (a
  zipper that stitches rings of different counts into even triangles, the round, square, flat and star profiles, dome and flat caps,
  mirrored copies); `src/tube.rs` and `src/lathe.rs`: a tube along a curve (open, or a ring) and a side outline spun about an axis (a whole
  turn or a slice); all GPU-free
- `src/curvetool.rs`: the curve editor the Tube and the Lathe share: the pen's stroke simplified to points, picking, moving, inserting
  and removing points, snapping, the `State` the scene's undo keeps of a curve, and the drawing of it over the view
- `src/mask.rs`: the per-vertex mask (0 free, 1 protected), allocated on the first mask stroke; brushes
  skip masked clay, and the vertex's fourth normal slot carries it to the shader
- `src/colour.rs`: painted colour (polypaint), a `u32` a point (sRGB bytes and how much paint, 0 for bare clay), only once something is painted;
  the Paint brush's step towards the colour, rubbing off, Fill and Clear, mixing by amount (an edge split, a level, a remesh), the carry across
  operations that build a new mesh (`carry_nearest`), and `COLOR_0` for a .glb (over white, linear light on the way out)
- `src/hide.rs`: hidden triangles (a bit each, and a bit a point when all its triangles are), the hide operations as chunked
  jobs, the xor change undo keeps, and how the bits cross subdivision levels; `SculptMesh::free` is what brushes ask
- `src/faceset.rs`: face sets (a `u16` a triangle, 0 for none), the point each patch is drawn by, the brush's reach, hide, isolate,
  mask, grow, shrink, new set from the mask or the hidden, the xor change undo keeps, how the numbers cross levels and a remesh,
  and the separation that cuts a set off as two meshes (`app/sets.rs` is the window's side: the menus and the split's worker)
- `src/setborder.rs`: the border of a face set (the mesh edges with the set on one side and something else on the other) and what
  polishing or creasing along it asks of the clay: Polish eases each border point along the tangent plane towards the middle of its
  two neighbours on the line (Taubin's pull and push, so it doesn't shrink) and hands the move to the points within the width, fading
  out; Crease digs the Crease brush's V along it. Moves in, moves out, so `app/border.rs` can lay them as a live preview, take them off
  and keep the old places as the one undo step; a mask or hidden clay holds, and a symmetry's mirror image of the border is worked too.
  It works on a `Clay`, a copy of the points, normals and what's free of mask and hiding (the triangles and neighbours are shared), so
  `app/border.rs` copies the model 100k points a frame and finds the border and every preview on a worker, laying the result 5k points a
  frame: no slider tick holds a frame (see the bench `BARRO_BENCH_BORDER` in `docs/TESTING.md`)
- `src/picture.rs`: Save a picture and Save a turntable without the drawing: the sizes (a multiple of the window, a preset or your own,
  never past 8K a side), the tiles a big picture is drawn in and the matrix that narrows the view to one (so tiles join pixel for pixel),
  the edges of a picture on nothing (premultiplied by the card's resolve, turned back), the turntable's angles, ffmpeg's command line and
  the PNG sequence's names; `src/renderer/piece.rs` draws a tile offscreen with the view's own pipelines, a few passes over a share of the
  triangles at a time, each step sent only once the card has finished the last, and the pixels come back on a worker; `src/app/picture.rs`
  is the dialogs, the jobs and the progress line
- `src/raytrace.rs`, `src/tracer.rs`, `src/shaders/trace.wgsl`, `src/app/trace.rs`: the ray-traced picture (see **Pictures**)
- `src/skin.rs`, `src/studio.rs`, `src/renderer/painted.rs`, `src/app/skinwork.rs`, and `fs_paint` in `src/shaders/clay.wgsl`: a model painted in Umber, shown as painted (see **Painted models**)
- `src/objects.rs`: the scene (see **Objects** below): a list of objects with an eye, solo, lock and ghost each, which show solid or ghosted,
  which the brush and picks can reach, which are exported, and the panel's folders and picks; GPU-free
- `src/gizmo.rs`: the gizmo's maths (handle places on the screen, which handle a point is on, what a drag on each asks for, snapping,
  the object's new placement, a pose change put in the object's own space); GPU-free, tested with plain numbers
- `src/pose.rs`: posing through the mask: each point's share of the change (the mask's weight, eased) worked out once when the pointer goes
  down and sent to the card, which moves the clay itself while the pointer is down; when it's let go the points go into the mesh a few
  pages a frame, with normals, bounds and the pages for the card, and the undo step is the points as they began
- `src/skeleton.rs`: the skeleton (task 46): joints with a parent and a twin across X, the matrices a turn of a joint gives each bone, the
  turn carried out on the joints below it (and recorded as an xor by joint number, so undo and redo find them again), `middle_under` (the middle of
  the clay under a click, by a ray through to the far side), `human_rig` (the person's joints placed in a starter figure the way clicks would), and
  `compute_skin` (each point's four bones and shares, on every core a page at a time, along the surface or through the air, then smoothed), `paint_words` (the brush's
  change to one point's shares), the joints' names (`auto_name`, `rename`), `frame` (a joint's own axes with its roll) and `move_joint`; GPU-free. `src/app/skeleton.rs` is the window's side: the
  worker that makes the skin, the click that puts a joint in, the Rest pose button, the joints drawn over the view and the controls in the
  gizmo's panel, the drag of a joint to somewhere else and the joint's name and roll. `src/app/skinpaint.rs` is the weight view (the clay tinted by one bone's
  shares) and the weight brush. `src/app/pose_demo.rs` and `src/app/skeleton_bench.rs` are for captures and the bench.
- Rigging that explains itself (task 115): `src/rig.rs` reads a model (a `Probe` of 60 thousand sampled triangles, so a 2.7 million point model costs what a small one does: the feet, hands, neck and
  crotch are found from the shape), says what it is (`classify`: two feet and tall is a person, two feet and not a bird, four a four-legged animal, anything else gets the guided way), places every joint
  with no clicks (`place`, and `place_from_clicks` for the guided way, `place_bendy` for a shape with no parts) and gives each joint a **role** (part and step along it: Arm, Leg, Spine, Head, Tail, Wing),
  which the skeleton keeps in the project (`Joint.role`, `Props.kind`) and `Structure::of` reads back. `src/rigik.rs` is what a drag does: two-bone IK with the middle joint going the way the
  limb's **pole** says (elbows back, knees forward, turned with the body), a foot kept facing as it was, FABRIK for a tail, a nod and a turn for the head, a lean from the spine and the body carried
  with the feet planted; every grab works on a copy of the pose at the press, so a drag is one whole pose. `src/rigpose.rs` is the pose library (bends from rest in the frame of the bone above, so they
  fit any proportions; the body put on the ground after; the same type is what Save pose keeps and Mirror flips). `src/io/glbskin.rs` writes a `.glb` with the skin (a node per bone, inverse bind
  matrices, JOINTS_0 and WEIGHTS_0), checked in Blender by `scripts/blender_check_rig.py`. `src/app/rigit.rs` is the Rig tool: its panel and menu (one list of controls, `rig_controls`), the press that
  takes hold of the part of the body under the pointer (the bone that holds the point most), the drag through the same session as the rings, and the guided clicks. Rig it, Remove rig and their undo
  go through `History::push_rig` (a step holding the skeleton and skin on the other side, swapped by `carry_out_rig`).
- Snakes, worms and rigs made by hand: `Centreline::of` (in `rig.rs`) walks the biggest piece of the clay from end to end along its edges, cuts
  it into 64 rings by how far along each point is and takes the middle of each, so the line follows a coil or an S. A body at least five times as
  long as it is thick, round all along and with every ring in one piece (a hand's fingers or a dog's legs make rings of several pieces) is a
  **long body** (`Kind::Long`): asked first when the model is much lower than it is wide (a snake on the floor touches it in patches that read as
  feet), after the feet otherwise. `place_long` puts 6 to 16 joints down the line from the thin end to the thick one. A drag along a tail or a long
  body bends the five bones up to the joint taken (`rigik::CHAIN_BONES`); a hand-placed joint bends its bone and the one above. Rig it's panel has
  **Put joints in yourself** / **Edit joints**, which open the gizmo's Bones, where **Hang from** re-parents the lit joint (`Skeleton::reparent`,
  never into a loop) and **Split bone** puts a joint halfway along its bone (`Skeleton::split`); a skeleton made by hand counts as rigged, so it
  poses by grabbing and exports to `.glb` like Rig it's. `scripts/captures/rigsnake.sh` and `rigedit.sh` show them.
- Many limbs (spiders, insects, octopuses, starfish, hands): `Limbs::of` walks the clay out from the point nearest its middle, cuts it into
  rings (at most 48, each at least three edges wide so a coarse model's rings go round unbroken) and each ring into the pieces that aren't
  joined: a tree of pieces from the middle out, where a limb leaving the body makes a fork. Branches too short to be limbs are trimmed. The body is
  every branch at least about half as thick as the body at its widest so far (an abdomen, a mantle), and the thin ones are limbs; `place_limbs`
  puts a joint in the body and two to five down each limb, fewer when the card's 48 bones run short. Five tips or more off three limbs is
  `Kind::ManyLimbs`. A drag on a limb bends it from where it leaves the body (`Skeleton::turn_branch`, so the other limbs stay). The Rig
  panel's **Or rig it as** presets (Person, Four legs, Bird, Snake or worm, Spider or octopus) skip reading the shape. Editing joints from the
  Rig tool puts their controls in the Rig panel; from the Gizmo menu the Bones panel stands at the view's top right, since it is too tall for the
  bottom middle where it hid the model's lower half. `cargo test --release write_animals -- --ignored` writes the test spider, octopus and
  starfish to `target/rigs/` and `scripts/captures/rigspider.sh` rigs them; `limbs_report` says what each model reads as.
- `src/sculptlayers.rs`: sculpt layers (task 39): the base and each layer's offsets (in the point's own frame, `multires::frame`, taken from the
  base) are channels of `layers.rs`, so a stroke's undo step carries their rows; `mesh.pos` stays what is shown, base + the sum of strength *
  offset. After a frame's dabs `sync` turns what moved into the active layer's offsets (so a stroke at 150% lands under the brush) or, on the
  base, moves the base and shows the layers again on its turned frames. `Settle` works the points out again a few pages a frame after a
  strength, an eye or an undo; `Edit` is a layer edit (add, delete, merge down, move, rename, strength, bake) as one undo step. Saved as `sl.*`
  per-point layers in the `.barro` (version 7); a save copies them by page like the points (`io::snapshot::ChannelCaches`, a channel known by `Layers::id`,
  `Dirty::layer_rows` saying which were written), so autosave costs the window next to nothing. A step that builds the model again (remesh,
  decimate, cut, split) keeps the layers in its own undo side (`MeshData::layers`), baked into the clay as it goes, so one undo brings them back;
  dynamic topology, a pose and replacing with a shape bake them first as a step of their own (`app/layerwork.rs`, no question). The subdivision levels
  carry them (`multilayers.rs`): the level maths runs on the base, each layer's offsets are prolonged up and what a step down leaves is kept per level
  and layer id (`Level::layers`, `MLYR` chunks in the `.barro`)
- `src/io/morph.rs`: sculpt layers as glTF morph targets, out and in (task 157, below).
- `src/layerpanel.rs`, `src/app/layerwork.rs`: the Layers panel (above the Objects panel) and the window's side of it; while a slider is dragged the
  card adds `strength - s_buf` of the layer's offsets (a packed word a point, sent a few pages a frame) to the points as it draws
  (`layer_a` in `clay.wgsl`, shaded from the screen slope meanwhile), and on release the points go into the mesh in order, 40 pages a frame
- `src/refpics.rs`, `src/refquad.rs`, `src/shaders/refpic.wgsl`, `src/refpanel.rs`, `src/app/refwork.rs`: reference pictures (task 41). `refpics.rs` is the
  model, with no window or card in it: reading PNG and JPEG (JPEG by `zune-jpeg`, EXIF turn honoured, shrunk to 2048 a side, mips made on the worker),
  where a picture is laid (a face: front, side or top; opacity, size, offset along the plane and its axis, flip, over or behind the model, both ends,
  lock, the eye), how it fades as the camera turns off its axis (full within 8 degrees, gone at 34) and the settings it saves (`settings.refs`).
  `refquad.rs` draws each shown picture as a blended textured square inside the view's own pass (behind the clay before it, in front after it;
  no depth test, so it is never pickable and `render_corner` and the thumbnail don't draw it). `refpanel.rs` is the pinboard (bottom right above
  Layers: tiles, the picked one's controls, a large view with wheel zoom and drag pan); `app/refwork.rs` reads pictures on workers (dropped files,
  the file picker, a paste, `BARRO_REFS`), takes the panel's actions and runs the drag that slides a laid picture. The files go in the project as
  `rpic` chunks (the project is version 10 once it has a picture) or are linked by path, per project
- `src/app/transform.rs`: the gizmo in the window (drawing, the press, the drag, the panel with the pivot and the numbers, the pivots)
- `src/objpanel.rs`: the Objects panel, floating at the bottom right, folding like the brush panel; its folders, Ctrl and Shift picks and drags
  (`drop_at` works out where a drag lands, GPU-free)
- `src/combine.rs`: a mirror copy of a mesh and a merge of several into one (points, triangles, mask, hidden triangles and a face set per
  source), GPU-free; `src/app/compose.rs` is the window's side: the workers, the landing, and the panel's arrangements as undo steps
- `src/app/scene.rs`: making another object active (a swap), adding, copying, deleting and bringing back, importing, picking across
  objects, parked objects' uploads
- `src/seen.rs`: what the camera sees of the model for a box or lasso (a depth grid laid from the triangles; used by the mask's box and hiding)
- `src/maskops.rs`: whole-mask operations (invert, blur, sharpen, grow, shrink, by cavity or peaks,
  box and lasso) as jobs that work a pass at a time on a copy, so a dense mesh never holds a frame
- `src/geodesic.rs`: reach along the surface (a fast march bounded by the brush radius over the vertex adjacency
  and triangles, kept in a block for each page the ball touches, so walks share nothing and a big ball is walked
  a page to a thread); `brush.rs` takes it for Grab (once, as the stroke begins) and for every other brush per dab
  when **Topological** is on, per symmetry copy, all of a frame's dabs walked side by side as the frame begins
  (`Stroke::walks_ahead`; a run of dabs within 1.2 radii of its first share one walk that starts in every one of their balls and goes
  over the union of them, so each point is as far as it is from the nearest dab, `geodesic::groups` and `Reach::walk_run`); `app/prewalk.rs` walks a Grab's reach once the pointer has rested over the clay, so the press finds it done
- `src/automask.rs`: the auto-masks (backface, cavity, peaks, topological, face set border) a stroke works out per dab without touching the
  painted mask; `maskops::cavity_value` is the one curvature measure it shares with by-cavity and by-peaks
- `src/symmetry.rs`: the symmetry settings and the copies of a dab they give (mirror planes, radial, world or local)
- `src/sym_ui.rs`: the Symmetry menu, and the planes, cut lines and ghost rings drawn over the view
- `src/strokepath.rs`: a frame's pen samples (each with its own pressure, size and lean) to dabs spaced
  along the path the pen took, within a time budget; a pen that reports its own position (Wayland) is the path itself
- `src/pencurve.rs`: the editable pressure curve (a monotone cubic through up to nine points) and its presets
- `src/keymap.rs`: every key, number pad key, pen barrel button and tablet key in one table (`defs()`: one record per `Action` with its id, name, group, keys, whether it is pressed or held, and the words to find it by). The shortcuts ask it (`KeyMap::fired`, `held`), the tips read it (`hint`, `with_key`, `paren`), the key editor lists it, and the README's key table is written from it (`BARRO_WRITE_KEYS=1 cargo test --release readme_keys`; a test fails when the table is out of date or the prose names a key no action has). What you change is saved in `keys.json` (only what differs from the table). A key matches exactly (**Shift+M** is its own row). A new action is a new variant and one `add(...)` line.
- `src/navpreset.rs`: the four navigation presets (Barro, Blender, ZBrush, Nomad) as plain questions (what does this drag do, does Alt-then-let-go zoom, does a finger sculpt), and the finger count. `app.rs` asks them as a drag begins. `preset_pen` in `keymap.rs` sets which pen buttons each preset comes with.
- `src/keysui.rs`: the key editor window and the first-run chooser (a strip along the foot of the view, asked once, remembered in `keys.json`). `BARRO_NAV=<preset>` skips the chooser (capture.sh sets `barro` unless `BARRO_NAV` is set; `BARRO_NAV=` empty leaves it to be captured).
- `src/pennative.rs`, `src/penwin.rs`, `src/penmac.rs`: the pen on Windows and macOS. `pennative.rs` has no system calls: it turns a `POINTER_PEN_INFO` (pressure 0..1024, tilt in degrees, the barrel and eraser flags, the history of readings a message holds) or a macOS tablet event (pressure, tilt -1..1, the button mask, proximity and which end) into the same readings and barrel buttons the other listeners give, and it is tested on every platform with recorded values. `penwin.rs` listens in front of winit's window procedure (a window subclass; every message passes on, so the pen still moves the pointer); `penmac.rs` is a local `NSEvent` monitor that hands every event back. Neither could be tried on a real tablet while they were written: board task 107 has the checks.
- `src/penbuttons.rs`: the barrel buttons and tablet keys from the pen thread (X11 raw buttons 2, 3, 8, 9 from the pen's device, a pad device's buttons for the tablet keys) and the Wayland tablet protocol (stylus button codes, pad buttons), kept until a frame reads them. A bound barrel button's pointer click is dropped in `raw_input_hook`, so it is the action's alone.
- `src/penprefs.rs`: the pen settings (strength and size curves, tilt, stabiliser, eraser end), saved as `pen.json`
  in the config folder; the **Pen** button in the top bar and its popover, with the pen check (live
  pressure, hardest press, lean, readings a second, the last four seconds as a line)
- `src/stabiliser.rs`: the lazy string the brush trails the pen on
- `src/vdm.rs`: vector displacement stamps (`Vdm`: a square of 3D offsets in the tip's frame, in half sides; read from an EXR or Barro's `.bvdm`, written as either; four made in code; `from_surface` cuts one from the model)
- `src/tips.rs`: the tip library (49 tips made in code with their groups and search words, the groups, favourites and your own files in the config folder's `tips/` and `stamps/`, kept in `tips.json`); `src/tipspanel.rs` draws it (the Tips and stamps panel in the stack); `src/app/tipwork.rs` is its window side and the Stamp brush's stroke (drag out, cut from the model)
- `src/sizemode.rs`: the brush size on the screen or in the world (the ranges, converting between them, how it's written)
- `src/units.rs`: what one unit in the scene is (mm, cm, m, in), how lengths are written, the maths behind **Set size** (the scale that gives a typed side, scaling about a pivot) and parsing "2.8 cm"
- `src/figures.rs`: the scale figures (28 mm and 32 mm miniatures, a coin, a hand): flat silhouettes with thickness, built in millimetres by ear clipping and an extrusion, and where each stands beside the model
- `src/app/printing.rs`: the unit, the size readout at the top of the view, the figures as ghosts (meshes the card holds under ids no object has), **View > Size and units**, the **Set size** dialog and the export dialog. Saved with the project under `print` in its settings
- `src/bvh.rs`: a tree of boxes over the triangles (ray, nearest point, boxes that meet a box), built across the cores on a worker; the checks and hollowing use it
- `src/printcheck.rs`: the print checks, GPU-free: open edges and the rings they chain into, non-manifold edges and pinched points, edges whose triangles disagree, closed parts wound inside out, triangle pairs passing through one another, and the wall thickness at each point by an inward ray; the tint slot each point gets and the places to step to
- `src/printfix.rs`: the safe fixes: cap small holes (`cap.rs`), thicken thin walls by moving points out along their normals, a mask of the thin parts
- `src/printkey.rs`: a plane as a cutting volume for `cutparts.rs`, the biggest flat cap a split leaves laid out on a grid so pegs go well away from its edge, pegs and slides joined to one part and sockets (grown by the clearance) subtracted from the other through `boolean.rs`, dowels (a hole in each part and a part of their own), magnet pockets in both faces or the underside of a base
- `src/connectors.rs`: the connector library as closed solids in a frame of their own (round, keyed, square, hex, triangle, frustum, snap-fit, dovetail and puzzle slides; dowels; the socket for each), no booleans
- `src/printfit.rs`: the printer's clearance (FDM from the nozzle, resin from the layer) and the fit coupon (a plate of holes and a plate of pegs at 0.05 mm steps, labelled with seven-segment digits)
- `src/stroketext.rs`: text as geometry from a stroke font made in code (letters, digits and a few marks as polylines on a four by six grid, so nothing to license): the strokes drawn thick on a fine grid, the outline of the filled cells traced and simplified to its corners, each blob and its holes (the inside of an 8) flat-filled by `cap.rs` and stood up into a closed prism, flat on a face or wrapped round a wall
- `src/printlabel.rs`: a number or name sunk into (or raised from) a flat face: the biggest rectangle of the text's shape that fits the face's raster with room to spare from its edge and from pegs, turned in steps from upright, a boolean for the letters
- `src/splitfit.rs`: split to fit the printer: a plan (cuts chosen on the model without cutting it, from the cross section at each place along the worst axis: the outline's length, how much of it is in thin walls and near a face set's border) and the cutting that follows it (each cut a keyed split, each part labelled and numbered from the bottom up)
- `src/printbase.rs`: miniature bases (round, oval, square, hex; the sizes minis come in; a bevel), the figure sunk into it with a join or standing on pegs with sockets in its feet, a label wrapped round the rim or under it, a magnet pocket under it
- `src/printorient.rs`: how a model stands on the plate, GPU-free: overhang tint and patches (a face leaning out past an angle that isn't on the bed), a search over turns (a sample of faces scored by what needs support and what of that lands on the model, the best three measured on every face), and islands and suction cups by slicing into columns and layers with rays up each column through `bvh.rs`
- `src/printdrain.rs`: the cavities of a hollow model (a surface with a negative volume), two holes suggested for each for the way it stands (lowest place and highest, each straight along up to the outside, the shortest of those near the extreme), and `drill`, which cuts holes into a model that is already hollow
- `src/printplate.rs`: the plate: flat faces of a part (normal and plane, a face set that is only that face marks a cut), the face that rests on the bed, the turn about the vertical that makes the smallest box, and max-rects packing onto as many plates as it takes
- `src/hollow.rs`: hollowing to a wall: a grid of inside-or-out and exact distance (through `bvh.rs`), surface nets for the cavity, each point put exactly one wall from the outside, drain holes subtracted through `boolean.rs`
- `src/app/printorient.rs`, `src/app/printdrain.rs`, `src/app/printplate.rs`: the bottom of the **Print check** panel (FDM and resin rows, stepping, turning to a suggestion), the bottom of the **Hollow** panel (cavities, markers, drill) and the **Plate** panel (the layout moved onto the objects, plates drawn on the floor, one file for each plate through the export dialog)
- `src/app/printsplit.rs`, `src/app/printbases.rs`: the **Split to fit** and **Base** panels (the plan is made on a worker and shown on the model before anything is cut; the base's outline is drawn under the figure as it is set)
- `src/app/printcheck.rs`, `src/app/printcut.rs`, `src/app/printfix.rs`: the **Print** menu and its panels (Print check, Cut and key, Hollow), the worker every fix goes through (one undo step, a piece becomes an object), and the overlays; `src/app/printdemo.rs` has the captures' models
- `src/surfring.rs`: the brush ring lying on the clay (falloff, mode, Clay buildup's square, the lean), drawn as egui shapes, also at each symmetry copy
- `src/pills.rs`: the pills on the view for what's left on that changes how a stroke lands
- `src/mask_ui.rs`: the **Masking** menu, the box and lasso you drag, and the job that's running
- `src/gputests.rs` (test only): headless draw tests on whatever card there is (`gpu_` prefix, see docs/TESTING.md).
- `src/renderer.rs` + `src/shaders/clay.wgsl`: the offscreen MSAA view, page uploads, the clay
  look
- `src/view.rs`: the looks (studio clay, five matcaps made in code at start-up, zebra), the
  silhouette and the wireframe; M, S and W, and the top bar's **View** menu
- `src/toolpanel.rs`: the brush panel floating over the view (grouped, the brush in hand lit, folds to just its name), each brush's group and hover words, and the key tests
- `src/app.rs`: the window, input, top bar, the cost overlay
- `src/bench.rs`: `BARRO_BENCH=<level>`, scripted strokes through the real input path
- `src/recipe.rs`, `src/app/recipe_play.rs`: `BARRO_RECIPE=<file>` or `--recipe <file>`, a file of steps Barro plays and then exits (see **Recipes**; `docs/RECIPES.md`)
- `src/io/`: opening and saving, none of it on the UI thread. `barro.rs` is the project file
  (format written out at the top of it), `atomic.rs` writes through a temporary file and a
  rename, `obj.rs`, `stl.rs` and `glb.rs` are the exchange formats, `print.rs` writes STL, OBJ and 3MF for printers at true size (a unit, y up to z up, leaving out what's hidden, thinning a copy with `decimate`, face sets as OBJ groups and 3MF materials, a 3MF object for each object or one merged), `weld.rs` joins the
  repeated points an STL or glTF brings, `session.rs` knows where recovery copies live and
  when the next is due, `snapshot.rs` is how a save takes the mesh without copying it (the
  triangles are one shared `Arc`; the points are kept in pages and only the pages a brush
  touched are copied again, so a save costs the window well under a millisecond at 5.2 million
  triangles, not 45); `reply.rs` writes what **File > Send back to Blender** sends (a glb with the mesh, Blender's number for each point
  while they still are the points it sent, the mask, and the face sets in an accessor of their own) and `prepare` says whether the order held
- `src/bridge.rs`, `src/app/blender.rs`, `tools/blender/barro_bridge/`: Blender (task 50). `--from-blender <file> --reply <path>` or a note in
  `<config folder>/bridge/inbox` opens a model from the add-on; `glb.rs` reads the add-on's `_BARRO_VID` (its own point numbers) and `weld::clean_numbered`
  then joins nothing by place, so Barro's point `k` is known to be Blender's point `n`; `Round` keeps those numbers and the triangles as opened, and the reply
  says the order held only while the triangles are still those. The add-on sends from a temporary copy (so your scene is never touched), reads the reply with
  its own `reply.py`, and lays it over the mesh as a shape key (or moves the points, or replaces the mesh when the triangles changed). Task 50b: a mesh that came
  with UVs or several materials keeps them in `Round::sent` (`io::reply::Sent`, read by `glb.rs` as a `layout`: a painting with no pictures), and when the
  triangles change the reply carries them over the new ones (`transfer.rs`) in two accessors named in `extras.barro` (`cornerUv`, `triMaterial`, with
  `materials` for the names), so a replaced mesh keeps its UVs and each face's material slot. **Into a Multires level** (the add-on's fourth way back) takes the
  sculpt of a mesh sent with its Subdivision Surface or Multires applied and makes it the displacement of the Multires level with that many points
  (`multires_reshape` from a copy of the sent mesh moved to the reply's points), leaving the base mesh as it was
- `src/umber.rs`, `src/app/umber.rs`, `src/io/painted.rs`, `src/transfer.rs`: Umber (task 109; its unwrap is `rebake::unwrap`); `src/skincarry.rs`: a painting through level steps and splits (task 116), see **Painted models**
- `src/baking.rs`, `src/io/baking.rs`, `src/app/bakeexport.rs`, `src/baking_tests.rs`: the game export pair (task 153), see **Game export pair**
- `src/lines.rs`, `src/app/lines.rs`: the **Lines** tool, guide and seam lines drawn on the clay (tasks 162 and 163), see **Lines on the clay**
- `src/app/levels.rs`: the **Levels** menu, D, Shift+D, Ctrl+D and Ctrl+Shift+D, the worker, the swap into the window;
  `levels_bench.rs` is its bench (`BARRO_BENCH_LEVELS`); `open_bench.rs` benches opening a file and a new sphere
  (`BARRO_BENCH_OPEN`, `BARRO_BENCH_NEW`)
- `src/primitives.rs`: the shapes (sphere, rounded cube, capsule, cylinder, torus, plane, eye and cornea) made from [`Settings`]: quad grids cut into
  triangles along the shorter diagonal, GPU-free and tested (the eye and cornea are in **Eyes** under Objects below); `src/app/primitives.rs`: starting one (File > New, the Objects panel's Add,
- `src/blobs.rs`: the Blobs shape: up to twelve balls and capsules whose surfaces melt into each other (`blend::smin` of their signed distances),
  sampled on a lattice and meshed by `hollow::surface_nets`, GPU-free and tested
- `src/primitives.rs`: the shapes (sphere, rounded cube, capsule, cylinder, torus, plane, blobs) made from [`Settings`]: quad grids cut into
  triangles along the shorter diagonal, GPU-free and tested; `src/app/primitives.rs`: starting one (File > New, the Objects panel's Add,
  Shift+A at the pointer), the worker that builds it again while a slider moves, the popover, and **Make it clay**
- `src/starters.rs`: the starter figures: the man, the woman, the stylised man and woman, the child, the head and the hand are Blender's CC0
  Human Base Meshes (1.4.1) cleaned up and packed into `assets/starters/*.bstr` (`src/starterfile.rs` reads them: 24-bit points on a 2^-19 m grid,
  triangle corners as differences, deflated; the x >= 0 half only, mirrored on load, so both sides match to the last digit). Real sizes in metres:
  man 180 cm, woman 168 cm, child 115 cm (the stylised man with a bigger head and a rounder body: the bundle has no child), 100 to 340 thousand
  triangles, each with face sets by part (head, torso, arms, legs, hands, feet, eyes; the head and hand have their own). Where they came from and
  the licence check are in `assets/starters/LICENCE.md`. `Settings::per_m` turns metres into the scene's unit (1000 in millimetres, which is the
  default), so a new man is 1800 units tall in a scene in millimetres. The dog and bird are CC0 too, from
  other makers (Quaternius's husky, Isa Lousberg's bird), and the cat is Empire's "Cat 3D Model (FREE)" from Sketchfab, **CC BY 4.0, so it is credited in the
  app** (its tooltip and **Help > Credits**, `src/credits.rs`; `assets/starters/LICENCE.md` has each one's page, licence line, hash and what we changed), made by `scripts/starters/make_animals.sh` (Blender 5.1 in background mode welds, smooths and subdivides: the low-poly husky three levels,
  the cat as the FBX comes (already one closed skin of quads), the bird's loose shells rebuilt as one skin by a voxel remesh; then numpy turns them to Barro's axes, cuts and mirrors them, names
  the parts from the rig's bone names, the cat's shape or the bird's shells, and packs them; the script takes the cat's zip and checks its hash). Real sizes: a dog 95 cm nose to tail (184 thousand
  triangles), a standing cat 71 cm with its tail, a 46 cm body (71 thousand), a bird 20 cm (111 thousand). The face sets: head, torso, legs, tail for the dog and cat; head, torso,
  wings, legs, tail for the bird. Rig it reads the cat as four-legged with a tail, and Stand, Sit and Walk lay on it. They
  are `Kind::Male` to `Kind::Bird`, so File > New, the Objects panel's Add and Shift+A all have them. The people's conversion is `scripts/starters/make.sh`
  (Blender 5.1 in background mode to evaluate the multires and subdivision levels, then numpy to weld, cut, mirror, label and pack)
- `src/app/remesh.rs`: the **Remesh** menu, V held and dragged, Ctrl+R, the worker, the progress pill with Cancel and
  the question about dropping levels; `remesh_bench.rs` is its bench (`BARRO_BENCH_REMESH`)
- `src/app/decimate.rs`: the **Decimate** section of the **Remesh** menu (how much to keep, sharp edges, the mask), the worker, the
  progress pill with Cancel and the question about dropping levels; `decimate_bench.rs` is its bench (`BARRO_BENCH_DECIMATE`)
- `src/app/retopo.rs`: the **Quad retopology** section of the **Remesh** menu (how many quads, what the loops follow, the density by face set and mask), the worker, the
  progress pill with Cancel and the question about dropping levels, and `quad_pairs`
- `src/app/quadwire.rs`, `src/renderer/quadwire.rs`: the quad wireframe (task 161): once a frame, with the wireframe on, each object that still has its pairing tells the card which
  triangle edges are a quad's diagonal (`retopo::diagonal_flags`, a word a triangle in the card's order); `fs_wire` leaves them out
- `src/app/boolean.rs`: the **Boolean** menu and panel (the first is the object in hand, the second is picked), the worker, the pill with
  Cancel, the seam and the blend's band drawn on the surface, and the second object's going and coming with the step (`splitlink.rs`);
  `boolean_bench.rs` is its bench (`BARRO_BENCH_BOOL`)
- `src/app/cut.rs`: the **Cut** menu, what a drag does with the Cut tool in hand, the worker, the pill with Cancel and the question
  about dropping levels, and the swap (one undo step named "Trim with a lasso"; a split adds its object the way a face set's does);
  `cut_bench.rs` is its bench (`BARRO_BENCH_CUT`)
- `src/app/curve.rs`: the Tube and the Lathe's side of the window: what a press and a drag do, the panel, the worker, the preview sent to
  the card as a parked mesh (`Renderer::preview`, with ids of its own), and **Make it clay**; `curve_bench.rs` is its bench (`BARRO_BENCH_CURVE`)
- `src/app/extract.rs`: **Extract as a shell...** in the **Masking** menu, its panel (level, thickness, side, smoothing), the copy and the
  builds on the worker, the preview sent to the card as a parked mesh drawn last (`Renderer::preview`), and **Make it**;
  `extract_bench.rs` is its bench (`BARRO_BENCH_EXTRACT`)
- `src/app/dyntopo.rs`: the **Dynamic topology** switch and its detail in the **Remesh** menu, the pill, the question about
  levels, and the hook that starts a stroke with it
- `src/app/files.rs`: the window's side of it: the **File** menu, Ctrl+O, Ctrl+S and
  Ctrl+Shift+S, the worker jobs, autosave, the unsaved-changes and recovery windows, and the save's picture of the view
- `src/update.rs` and `src/app/updater.rs`: the updater. `update.rs` is the work (versions, picking the
  build for this machine from a release's files, the sha256 check, unpacking, swapping in, the once-a-day
  settings in `update.json` in the config folder), all of it off the window's thread; `updater.rs` is the
  question, the progress bar and the bottom of the **File** menu. Restarting goes through `After::Restart` in
  `files.rs`, so unsaved work is asked about first. `docs/RELEASING.md` says how it works for people
- `src/camviews.rs` + `src/app/cameraview.rs`: the axis gizmo in the view's top right corner (egui shapes over the picture, no extra pass), saved views (kept in the project's settings JSON, key `views`), and the **View** menu's lens, look-from and saved-view entries; hold **A** while turning to settle on the nearest side; saved views can be renamed in the menu
- `src/corner.rs` (+ `Renderer::render_corner`): the whole model small, black on light, in the corner under the gizmo, from the view's turn with no perspective, framed on the bounding sphere; **View > Whole model in the corner** (`BARRO_LOOK=studio+corner`). A second pass over every triangle, so it is drawn only when the model or the turn changed (not on zoom or pan) and, on a big model, not more often than `gap` (triangles / 25 000 ms, up to a quarter of a second); a box on it shows what the view covers, a click frames the model. `src/numpad.rs`: the number pad's 1, 3 and 7 (Ctrl for the opposite) look from a side; egui can't tell the pad from the number row, so `main.rs` runs eframe on its own winit event loop (`numpad::Watch` wraps eframe's handler) and reads each key press's place on the keyboard (`KeyCode::Numpad1`) and the Ctrl keys on the way to egui, the same on Linux, Windows and macOS
- `src/camera.rs`, `src/pen.rs`, `src/theme.rs`: from Umber, unchanged but for names (the camera has since gained glides between poses and focal lengths)
- `src/icon.rs`: the window icon, rendered from `assets/icon/barro.svg` (the bolder `barro-small.svg` at 32 px and under);
  `scripts/render-icons.sh <dir>` writes the .ico, .icns and PNGs for the release, `scripts/install-linux.sh <binary>`
  installs the .desktop entry and the scalable SVG into hicolor
- `scripts/capture.sh`: screenshots and video on a hidden display (see `docs/TESTING.md`)

## The top bar and the brush panel

The brushes live in a panel floating at the top left of the view (Umber's rail look, with names and
keys because Barro has no brush icons yet), grouped **Build**, **Shape**, **Carve** and **Move and
mask**; the brush in hand is lit, and a click on the header folds the panel to just that brush. The top
bar is only menus (**File**, **Masking**, **Auto-mask**, **Levels**, **View**) and what you reach for
mid-stroke (**Size**, **Strength**, **Symmetry**, **Undo**, **Redo**), so a new brush goes in the
panel (give it a group in `Tool::group` and a key) and a new menu entry in the menu it belongs to,
and neither widens the bar. **File > New** is where a new sphere, rounded cube, capsule, cylinder or torus starts; **Shift smooths**, the strength Shift
uses with every brush, is the slider at the foot of the panel. At 1280 px the bar uses about three
quarters of its width. The pills sit to the right of the panel.

**Keys for brushes.** The number row, **1** to **9** then **0**, is for the ten brushes you reach for
most, in the panel's order: Draw 1, Clay 2, Clay buildup 3, Inflate 4, Smooth 5, Flatten 6, Pinch 7,
Grab 8, Dam standard 9, Mask 0. Every other brush takes a letter that says its name (Crease is **C**, Scrape **R**, Polish **P**, Snake hook **K**, Elastic grab **E**).
A new brush takes the nearest free letter; the letters already spoken for are **X** (the X mirror plane), **M**,
**S**, **W** (look, silhouette, wireframe), **F** (frame), **G** (face sets), **D** (levels), **H** (hide, held for a box), **I** (invert, with Ctrl),
**N**, **O**, **Z**, **V** (voxel size), **Y** (the Tips and stamps panel; with Shift, Cut from the model; with Alt, a star on the stamp in hand), **Q** (size and strength), **A** (align the turn to the nearest side) and the backtick (the quick menu, held). A test in `keymap.rs` fails when two actions come with the same key or a brush takes a
letter another action uses (a Ctrl chord may share one: Ctrl+R remeshes, R is Scrape). The key editor (`File > Keys and navigation`, F1) is where people change them.

**Size and strength on the model** (`adjust.rs`). Hold **Q** over the model and move the pointer: the first
10 points of travel pick the axis (across is size, up and down is strength) and it holds to that one until you
let go, so a wobble never changes the other. The ring stays where Q went down, at the new size with the old one
faint behind it, and the readout sits under it. Size scales by the same share for each point (600 points cover
4 to 400), strength takes 260 points for none to full. The value follows the pointer's place and never the pen's
pressure, so a pen hovering or pressing gives what a mouse does. Escape or a right click puts both back and the
ring goes until Q is let go; the stroke, the view's turning and the usual ring stand aside while Q is held. F is the frame, so
the key is Q (V is the voxel size).

**Size on the screen or in the world** (`sizemode.rs`). On the screen (the default) the ring is the same number of
points across at any zoom, so zooming in gives finer detail. In the world it's the same size on the clay, so a plate's
width or a row of rivets holds as you come close. The **World** button beside the Size slider turns it on (so does a
right click on **Size** or the button), and a **World size** pill sits with the others while it's on; click it to go back.
One number holds the size in whichever unit it's kept in (points, or model units, millimetres once the model has them), so
the slider, `[` and `]`, the Q drag and the pressure-to-size curve all work in both; the world range is scaled to the
model's reach (a 250th to 1.2 times). Switching converts at the clay in the middle of the view, so the ring doesn't
jump. Saved with the project as `world_size` beside `radius`; `BARRO_WORLD_SIZE=1` opens in it (for captures).
In the world the ring's width on the screen is read from the depth of the clay under the pointer, so it grows as you come
close and is a little larger on the near side of a ball than the far.

**The ring on the clay** (`surfring.rs`). The ring lies on the plane the surface makes under the brush (the clay's normals
within its reach, weighted as the falloff is, so a bump smaller than the ring doesn't tip it), so on a slope it's the
ellipse the brush really is. A second line marks where the brush is at half strength, and a soft gradient inside deepens
to the middle. The colour says what it'll do: brass to build, a warm red to dig (Alt, or the pen's eraser end), ivory
to smooth, a charcoal fill with an ivory line to mask (hollow mark for rubbing it out), with a small mark at the middle
(a cross, a bar, a wave, a solid or a hollow square) for anyone who can't tell the colours apart. Clay buildup draws the
square it lays (solid to where it's at full strength, faint to where it fades) inside the circle of its size, turned
with the stroke's heading or the pen's lean, and with a short line along the clay for the lean where it steers (Clay
buildup, Flatten). Every symmetry copy gets the same shape, fainter, where it lands. The Q ring lies on the clay too.
It is all egui shapes over the view: no mesh and no pass. Where the brush is past the model's edge mid stroke, it's the
flat ring on the screen. `scripts/captures/ring.sh` shows each look.

## Brush chords

Alt works the brush the other way (digs instead of builds), Ctrl paints the mask (Ctrl+Alt rubs it
out), Shift smooths. They match ZBrush and Blender. Ctrl and Shift pick the tool when the stroke
begins; Alt is read on every dab. Each brush keeps its own strength, so Shift smooths at Smooth's
and Ctrl masks at Mask's, whatever brush is picked. Under some window managers Alt+drag moves the
window, so turn that off there.

## Masking

The **Masking** menu in the top bar holds the whole-mask tools. **Invert** (Ctrl+I) swaps masked and
free; **Clear** (Ctrl+Shift+I) frees everything; **Grow**, **Shrink** and **Blur** reach as far as
the **Reach** slider says, set against the size of the model, so they do the same on 20 thousand
triangles and on five million; **Sharpen** firms soft edges up; **By cavity** masks hollows and
creases and **By peaks** masks ridges (both add to what's masked). **Paint with** picks what a Ctrl
drag does: the brush, a **Box**, or a **Lasso**. Ctrl+Shift+drag draws a box from any brush, and Alt
at the end of a box or lasso frees what it covers instead. Boxes and lassos take only what the
camera can see, not what's behind it.

Every operation is one undo step. Each runs as a job (`maskops::Job`) on its own copy of the mask,
a pass or a ring at a time within about 6 ms a frame, and the mask on screen changes once, when
it's done; only the vertices that changed go to the GPU and into undo. While one runs, the mask
can't be painted. Hiding parts of the model is in `hide.rs` (see the code map).

## Painting colour (`colour.rs`)

- **Out of the window for now** (the user's choice on task 152: colour belongs to Umber, keep Paint for scripts and agents). `Tool::in_window` is false for it, so the brush panel, the quick menu and the key editor leave it out; `BARRO_TOOL=paint` (or a saved setting) picks it, and its bar, fills, saving and the `COLOR_0` export work as before.

The **Paint** brush paints colour on the points under it, for blocking out a model's colours before Umber bakes them; the bar over the view has
the colour, **Fill** (all of the clay the mask leaves free) and **Clear**, each one undo step, and Alt rubs paint off. A colour is a `u32` a point:
red, green and blue as sRGB bytes and how much paint there is, so a soft brush leaves a soft edge and rubbing off thins the paint without
changing its colour. Nothing is kept until something is painted, and a colour with no paint left anywhere is dropped.

It goes wherever the points go: a stroke's undo keeps the colours it painted over, dynamic topology mixes the two ends of an edge it splits,
levels carry it up (a new point the mix of its edge's ends) and keep what a finer level painted beyond that as offsets to put back
(`Level.colour`, `MCOL` chunks), remesh and decimate carry it by where each new point sits on the old surface, and booleans, cuts and print
repairs take the colour of the nearest place on the old surfaces, on the worker. Mixing goes by how much paint each point has, so bare
clay's white never washes into paint. A project with paint is version 13 (`VCOL`).

On the card a model with paint has a second vertex buffer, four bytes a point, drawn by its own pipeline (`vs_colour`), sent whole when the
colour is new and a page at a time after that; a model with none costs nothing. The studio look puts the paint in place of the clay's colour,
the matcaps shade it with their own light. In a .glb it is `COLOR_0`: the paint over white (so bare clay changes nothing when it multiplies a
material), in linear light as glTF has it, with how much paint in the fourth byte so it comes back into Barro as it went.

## Face sets

A number on every triangle (`faceset.rs`; 0 is no set, painted ones start at 1), for dividing a model into parts you
can work on one at a time. The **Face set** brush (**G**) paints the current set onto the triangles whose middle is
under the brush (and under each symmetry copy of it), never into hidden clay; Alt takes them out of any set. A right
click on the model picks the set under the pointer and opens its menu, and the **Masking** menu has the same for the set
in hand: **Hide**, **Isolate** (hide the rest), **Mask** (the set and its border), **Mask the rest** (every point that
touches none of it), **Grow** and **Shrink** a ring, **Split off**, **Polish border...** and **Crease border...** (a panel with
strength and width sliders and a live preview on the clay: the border's zigzag eased into a smooth line along the surface, or cut
in as a groove; one undo step, and the mirror image of the border is worked too where a symmetry is on), and a new set from the
mask or from what's hidden. The **Auto-mask** menu's **Face set border** keeps a stroke inside the set it began in.
Each is one undo step and takes a few milliseconds even at 5 million triangles, so none runs as a job.

- **Storage.** `FaceSets` holds the numbers in an `Arc<Vec<u16>>`, empty until the first paint (one comparison for a
  model that has none), and a number a point, the set most of its triangles are in (ties to the bigger number), which is
  what the view draws. `Change` is the triangles that differ and the xor of their numbers: undo keeps it, and applying
  it again goes the other way. A stroke keeps each triangle's old number once (`Before::sets_tris`), a whole operation
  is `SculptMesh::set_face_sets`, and both end in `History::push` or `push_sets`.
- **The view.** The card gets nothing new: the fourth number of a point's normal, once the mask alone, now holds the mask
  in its low byte and the set's palette slot (1 to 255, going round) in its high byte, so the vertex is still 20 bytes and
  the draw reads no more than it did. The vertex stage turns the slot into a colour (golden-angle hues, the same maths as
  `faceset::colour_of`) and the pixel blends the points' tints across the triangle, so a patch fades out over the
  triangles at its edge. The tint is on in the studio and matcap looks (not zebra or the silhouette) and shows in the
  wireframe; **View > Face sets** turns it off, and the brush shows it anyway. Hiding, masking and splitting read the
  triangles' own numbers, not the points', so they're exact whatever the tint shows.
- **Levels.** A triangle's children are made as `4t` to `4t + 3` and inherit its number, and are then sorted by their lowest
  point so the picking pages stay as tight as a plain mesh's (left in made order they came out about 1.8 times wider).
  Each level keeps `made`, where each of its triangles was made (4 bytes a triangle, saved as the small-letter `mkid` chunk),
  and subdivide, raise and lower carry the hidden bits and the numbers through it (`hide::gather_bits` and `scatter_bits`,
  `faceset::gather_ids` and `scatter_ids`) instead of going by index. Stepping down takes the first child's number and keeps
  the xor of the rest in the level's `sets` (in made order), so stepping up puts back exactly what was painted. Saved as `FSET`
  (and `MSET` per level), file version 5.
- **Remesh.** Each new triangle takes the number most of its three corners' nearest old triangles have
  (`faceset::carry_remesh`), and is hidden when most of them are (`hide::carry_remesh`).
- **Split.** `faceset::split` doubles the points a set shares with the rest, gives the set's triangles the copies, puts
  everything in page order again and carries the mask, the hidden bits and the numbers along. It changes the topology, so it
  runs on a worker like a remesh, drops levels (asking first) and undoes as a whole-mesh step. Until the multiple-objects task
  it is a disconnected part of the one mesh: the **Isolate** and **Mask the rest** entries are how you work on it alone.

## Auto-masking and the pills

The **Auto-mask** menu in the top bar protects clay for each stroke without painting the mask, so the
mask you made stays as it was and turning an auto-mask off puts the clay back in play at once.
**Backface** keeps a brush off clay that faces away from the surface under it (the back of an ear, the
far side of cloth); **Cavity** keeps it to hollows and creases, **Peaks** to ridges (one or the other).
**Topological** measures the brush's reach along the surface instead of through the air, so Grab on one
finger never pulls the next one and the upper lip can be worked without the lower: a vertex counts only if
the surface gets to it within the radius, and the falloff uses the longer of the two distances. Grab walks
the surface once as the stroke begins (each symmetry copy from where it lands), and does it before the press when the pointer has rested
over the clay for 0.06 s (`app/prewalk.rs`, kept only for that place, size and revision of the clay), so the press finds it done; the other brushes, Mask
included, walk it for every dab. On open clay it's the same brush, since there's nothing to go round.
It costs a walk, about a quarter of a microsecond for every vertex under the brush, so it's skipped
where the surface in the ball faces within about 75 degrees of the dab's own (a single sheet seen from above,
with no wall or underside for a second sheet to hide behind). Each walk keeps its distances in a block for
each page the ball touches and shares nothing, so the walks of a frame's dabs (each symmetry copy's too) are
made side by side as the frame begins, from where the dabs land on the clay as it then is (the dabs after the
first see it a touch moved, which only shows in the last few per cent of a dab's edge), and a ball of a dozen
pages or more is walked by the pool a page to a thread, in bands of distance, so a big Grab has its press
at a third of what one thread takes. The time counts in the dabs' cost the per-frame budget measures, so a
slow walk spaces a fast stroke wider (down to the budget's floor of 12 dabs). Level 9 bench on a shared machine
(brush ms, median / p95): a walk of 55 thousand vertices 14.5 ms on one thread, 4.0 to 4.5 by pages; Grab's press
about 15 ms with the first walk, 6 to 8.7 with the walk in the press (4.6 against 0.5 with it off in `grab_timing`), and 0.5 ms with the walk made
while the pointer rested (4.3 to 5.8 in the bench with `BARRO_BENCH_HOVER=4`, where the frame's other work is in it too, against 7 to 9 with none); Draw fast zigzags, 16 dabs a frame
on a rough surface, 25.8 / 87 before, 12 / 25 now, 6.7 / 15 with it off (the frame alone, in `frame_timing`: 18.7 ms
before, 4.4 now, 2.5 off). What is left of a Draw frame is the one longest walk (a ball of 15 thousand points takes 2 ms by pages), which the pool can't shorten.
Backface, cavity and peaks apply to the sculpting brushes, not to Mask or Grab. Cavity and peaks read the curvature the way the
Masking menu's by-cavity and by-peaks do, averaged over two rings of neighbours and measured once per
vertex per stroke, so a stroke that builds a ridge doesn't find more ridge to build on.

A pill sits along the top left of the view for everything that's on and changes how a stroke lands
(**Mirror X**, or whichever symmetry is on, **Backface**, **Topological**, **Cavity**, **Peaks**); click one to turn it off. The settings are saved with
the project. `BARRO_AUTO=backface+peaks` (or `topological`) opens with them on (for benches and captures).

## Symmetry

The **Symmetry** menu mirrors across X, Y and Z (any mix) and copies round an axis (**Radial**, 2 to 16
copies, about X, Y or Z); they stack, so X with radial 6 is twelve copies. **World** works about the scene's
axes, **Local** about the model's own (the object's placement, which the gizmo sets; brushes work in the object's own space, so
**Local** is the identity there and **World** is the scene's axes seen through the object: `Symmetry::copies_in`). Every brush lands each copy the same way: Grab drags each copy its own
way, Clay's height cap and Clay buildup's square tip turn with the copy, and Mask paints in every copy. Copies
that reach one another (a dab near a plane) are worked out from the same mesh and merged per vertex, averaged
by brush weight at the strongest's strength, so the seam is done once and not twice. A faint sheet marks each
plane with a line where it cuts the model, a line marks the radial axis, and a ghost ring shows where each
copy lands. The pill names what's on (**Mirror XZ**, **Radial 8 on Y (local)**). Saved with the project (a
file from before has only Mirror X). `BARRO_SYM=off|x|xyz|radial8|x+radial6z|...+local` opens with it set.

## How sculpting works now

1. The mesh is sorted so each run of 1024 vertices is a compact patch of the surface (a
   **page**), with its own bounding box.
2. A dab finds the pages its sphere reaches, works out each vertex's new place a page per core
   from the old positions, then writes them, keeping each vertex's first position for undo.
3. At the end of the frame, normals are refreshed for the moved vertices and their neighbours,
   the page bounds and picking pages are refitted, and only the changed pages are sent to the
   GPU.
4. The view is drawn only if the camera, size or mesh changed.

First numbers (RTX 4080 SUPER, hidden display, median per frame while sculpting): 1.3 million
triangles, 0.6 ms brush and 1 ms normals; 5.2 million, 1.1 ms brush and 2.9 ms normals. Spikes
to 40 to 50 ms at the start of some strokes are the first thing to chase.

## Files

A `.barro` is a list of checksummed chunks (header with the camera and brush settings, points,
triangles, one chunk per per-vertex layer such as the mask), each packed with lz4 after its
bytes are split by position in the value, which takes floats and indices to a third or a
quarter of their size. It carries a version from the first save: an older file always opens, a
newer one is refused by name. A chunk tag starting with a capital is one the work depends on (an
older Barro refuses the file rather than lose it); a small letter is skippable.

- **Saving:** the window copies the mesh (7 ms at 1.3 million triangles, 37 ms at 5.2 million),
  a worker packs and writes a temporary file beside the target, flushes it and renames it into
  place. The file it replaces stays as `name.barro~`.
- **Autosave:** 30 seconds after a change, once the pen is resting (four times that at the
  latest), the same writer keeps a copy in `$XDG_STATE_HOME/barro/recovery`. A clean save or a
  close you chose removes it; after a crash the next start offers it back.
- **Open and import:** `.barro`, OBJ, STL (binary and text) and glTF/GLB. Imports weld points at
  the same place, drop broken triangles and say so. Everything goes through the same paging as
  the sphere (`SculptMesh::new`; a `.barro` is already in page order, so it skips the sort).
- **Export:** OBJ (with normals), binary STL and GLB (with the sculpt layers as morph targets: see "Sculpt layers as blend shapes" below).
- **The picture in a project:** a save from the window asks the next draw for a small picture of the view
  (`Renderer::render_thumb`, 256 pixels wide, the view's own aspect, drawn through the corner's globals into targets of its own and
  copied into a buffer the card maps; `thumb_take` polls without waiting, so nothing stalls). The worker joining the points waits
  for it (up to five seconds, then saves without), encodes it as a PNG (`io/png.rs`, `flate2`) and writes it as the small-letter
  `thmb` chunk straight after `HEAD`. A Barro from before it skips the chunk, so the file stays at the version its mesh needs
  (no bump: version 5 is still the newest, and a plain project is still version 1). `barro::glance` reads `HEAD` and the picture only.
  On Linux the same picture is filed in the desktop's thumbnail cache (`io/deskthumb.rs`, `thumbnails/large`, named by the MD5 of
  the file's address) once the file is written.
- **Recent files:** `recent::Recent` keeps the last ten paths in `recent.json` (config folder), moving a repeat to the top; opening
  (not a recovered file) and saving add to it. **File > Open recent** (`app/recent.rs`) has a worker look at each file when the menu
  opens (`recent::peek`: is it there, triangles, the picture), so a sleeping drive never holds a frame; rows for missing files are
  greyed with "not found" and kept, a cross takes one off, **Clear the list** all. Opening goes through `After::OpenPath`, so unsaved work is asked about first.
- **For other tasks:** call `self.files.changed()` wherever the work changes outside a stroke,
  undo or redo (a remesh, a mask fill), and add per-vertex layers in `BarroApp::snapshot` and
  `apply_loaded` (`src/app/files.rs`).
- **Scripts:** `barro <file>` opens a file on start; `BARRO_AUTOSAVE_SECS` shortens the wait for
  captures; `BARRO_RECOVERY_DIR` moves the recovery folder.

## Objects

The scene is a list of objects (`objects.rs`), each with its own mesh, mask, hidden triangles, face sets, subdivision levels, undo
history and save caches. The window keeps working on **one** mesh in `BarroApp`'s own fields (`mesh`, `history`, `level`, the caches
in `files`) exactly as it did before there were objects: that is the active object, and every brush, mask, remesh and level step acts
on it without knowing there is a scene. Every other object is parked in a `Slot`, and making another one active swaps the two (moves,
no copying) while the card swaps buffers the same way (`Renderer::switch`), so a parked object stays on screen with its buffers
untouched and one object costs what it always did. Switching waits for a stroke, an undo, a rebuild or a stream to finish.

- Undo is per object: the active object's history (the memory they hold is one budget, below). A topology step (levels, remesh, split) is that object's.
- Eye, solo, lock and ghost: an object with its eye off isn't drawn. Soloing any object draws the soloed ones solid and the rest
  that are on as ghosts. A ghost is drawn faint (blended, desaturated, no depth write) and can't be sculpted or picked. A locked
  object can be seen and picked but nothing changes it (brush, mask, hide, face sets, levels, remesh and undo say why and refuse).
- Picking: a ray takes the nearest object that shows solid; the brush acts on the active object only where nothing else is in front
  of it. **Shift+Alt click** on another object (or its name in the panel) makes it active.
- `.barro` version 6 holds every object (version 8 when the panel has folders, 11 when one is inside another or ghosted, see below): the first object's chunks as before, then `OBJT` and that object's chunks for each of the
  others (see `io/barro.rs`); a file from before objects, or with one, opens as one object. Export writes the objects that show (or
  the soloed ones): OBJ as one `o` group each, STL and glTF joined into one mesh. **File > Import model** and the panel's
  **Import** add an OBJ, STL, glTF or project's objects to the scene.
- **Split off as an object** (face sets) cuts the set's triangles into a new object next to the active one; what's left stays.
  The split is one undo step: undoing it restores the active object's shape and takes the new object away (held with its own history), and
  redoing it brings the same object back in its place (`splitlink.rs` follows the step by its number; the link ends when the step is let go).
- **One undo budget.** Each object has a history, and `history::share_budget` lets the oldest step of any of them go while they hold more
  than the one budget between them (step numbers are counted across histories, so ages compare; each keeps its newest step, and pins count).
  The window runs it once a frame (`undo.rs`); the Undo hover, its menu and the corner line show the total.
- An object has a placement (a move, a turn and one scale, `Object::transform`, the live one in `BarroApp::object` for the active object),
  set by the gizmo (see **Gizmo and pose**). The card applies it per draw (`Draw::model`, one slot of the globals buffer a draw, picked with a
  dynamic offset), so a moved object costs no upload. Everything that turns the view into the clay works in the object's own space: the
  camera is seen through the placement (`OrbitCamera::in_frame`), so rays, depths, the brush size, the ring, the guides and the mask's box
  and lasso need no change; only picks across objects (`app/scene.rs`) carry a ray into each object's space. Export writes each object where it
  stands (`Scene::placed`); the project keeps the placement and the points apart.
- **Shapes.** **File > New** lists sphere (the icosphere, at the detail levels, as before), rounded cube, capsule, cylinder and torus; the
  Objects panel's **Add** and **Shift+A** at the pointer add one as a new object (on the surface under the pointer, standing on it, or at the middle
  of the scene), and "Replace the object in hand with" swaps it for one. A shape stays **live**: a popover has its sizes, rounding, ends and detail,
  and each change builds it again on a worker and swaps it in the way a level step is. The first stroke, a mask, a level step, a remesh, another object
  made active or an undo ends it (so does **Make it clay**); a replacement is put on the undo stack as one step then, so undo brings the old object back.
  Quads are all about one size (the detail is quads along the longest side), each cut along its shorter diagonal, which keeps six neighbours on every
  inside point for Loop subdivision, remesh and the brushes.
- **Eyes.** **Eye** and **Cornea** are in the same lists (File > New, Add, Shift+A, Replace) and stay live the same way. The eye is a ball looking along +Z
  with three face sets, **1 sclera, 2 iris, 3 pupil**, for a stylised character; its sliders are the radius, the **Iris** and **Pupil** as angles from the front
  to their edges (35 and 14 degrees to start; the pupil is held inside the iris), the **Iris dish** (0 follows the ball, 1 is flat across, a little over 1, the
  starting 1.15, is a gentle hollow) and the detail. It is the cylinder's box grid bent into a ball: a square grid of quads drawn out to a disc at the front and
  the back, so no point is a pole, and rings of points between at chosen angles from the front, two of which are the pupil's edge and the iris's, so each face
  set's border is a true circle of points whatever the detail (`eye_sets` gives each triangle its set from how far its corners are from the front). The
  cornea is the same ball with a plain surface, 4% bigger than the eye's starting radius (`CORNEA_OVER`), whole (reach 180) or a cap over the front down to
  the angle **Reach** says, an open bowl with one edge ring. It is a second object to add beside the eye, its radius set a few per cent over the eye's. A pair of
  eyes is one eye, moved to one side and mirrored with **Mirror** (Ctrl+Shift+X across the scene's X), which keeps the face sets.
- **Blobs** (`blobs.rs`, the popover's `blobs_ui`). A blockout in the shapes list (File > New, Add, Shift+A, Replace) of balls and capsules that fuse
  while they move, which today's Merge then voxel remesh does only with a hard crease. Each ball has the signed distance to its surface (a capsule's is
  the distance to its line less the radius) and the blob is their smooth minimum, `blend::smin`, so with a Blend of nothing it is a plain union and
  with one a neck fills wherever two surfaces are closer than the Blend. The field is sampled on a lattice lined up with the origin and meshed by the
  surface nets `hollow.rs` has (one point per cell, one quad per crossed lattice edge), and each point is then drawn onto the true surface by two steps
  along the field's slope, at most half a voxel each, so the mesh is as round as the radii say and has no stair steps. The voxel is the longest side over
  the detail, never more than half the smallest radius (so a thin ball isn't lost) nor finer than 1/200 of the longest side. The popover has a row
  of numbers to pick a ball, **+** (another beside it) and **Remove**, X, Y, Z and Radius sliders for the one picked, a Capsule box with its far end's
  sliders, Blend and Detail; each change builds again on the worker like any shape, and **Make it clay** keeps the mesh, which is one closed skin.
  Doubled sheets: where two surfaces lie closer than a voxel or two (the gap between balls, a closing crease) one point to a cell would pinch them into a
  doubled edge, so the field is first made right with the remesh's own `critical` cells (the outside corner nearest the surface turns in, joining the
  sheets). A random test of sixty blobs (up to seven balls and capsules, any blend and detail) comes out closed every time.
  Build time (release, `blobs_timing`): the default blob (three members) 12.6 ms at detail 56 (15 thousand triangles), 19.5 ms at 96 (44 thousand), 49 ms at
  160 (123 thousand); twelve balls 7.8 ms at 56 (24 thousand), 19.8 ms at 160. All on the worker, so a slider drag keeps the frame.
  Not yet: dragging a ball in the view (sliders only), a capsule with a different radius at each end, Tube sections as members, and a ball that
  is carved out (subtract) instead of added.
- **Lids that fit the eye** (`src/lids.rs`, `src/app/lids.rs`). With a head and an eye as two objects, **Fit the lids of <head> to this eye...** in the eye's
  right-click menu in the Objects panel (or the **Lids...** button there, which picks the first other object called an eye) opens the **Fit lids to eye** panel:
  the eye, a **Clearance** and a **Reach**, each as a part of the eye's radius (6% and 30% to start; the cornea is 4% over the eye). The object in hand's clay that
  is inside the eye, or nearer to its surface than the clearance, is pushed out along the shortest way (for a ball, straight out from its centre) to stand the
  clearance from it, and clay up to the reach past the clearance is drawn out with it by a parabola that is level where it meets the pushed clay and as steep as the
  rest where it meets that, so the lids wrap the ball with no step and no dent ring; clay further than the reach does not move. The eye's real surface is used: the
  eye's mesh is carried into the head's space (both objects' transforms) and asked for the nearest point and which side of it the clay is on (`Bvh::nearest`, so a
  sculpted eye or a cornea works as well as a plain ball; `Surface::Ball` is the exact ball for tests). Masked and hidden clay stays put and half-masked clay goes half
  way. The points near the eye are found from the model's pages and copied for a worker, which answers with the moves; they are laid on the clay 10 000 points a
  frame and kept as one per-point undo step (the same step a stroke keeps, just the points and where they were), labelled "Fit lids to <eye>". The model is held
  (`swapping`) while it runs, so no stroke or object switch lands in the middle.
  Tested without a window: a unit sphere head with an Eye pushed half into it (no point nearer the eye's centre than its radius plus the clearance, none beyond the
  reach moved, none folded, all moved outwards, the ball and the mesh agreeing), masks, the lift's shape, and the undo step restoring the points exactly.
- Not yet: mirror, merge and folders.

### Mirror, merge and folders (`combine.rs`, `app/compose.rs`, `objpanel.rs`)

- **Picking several.** Click a row to work on it. **Ctrl click** picks or lets go of one (the object in hand counts as picked from the first
  Ctrl click), **Shift click** picks a run from the last one clicked, and a click on a folder's row with either picks all its objects. What
  **Merge**, **Mirror** and **Folder** act on is the picked objects, or the one in hand when none are picked (`Objects::targets`). While
  the Boolean panel is open a Ctrl click still names the second object, as it did.
- **Mirror** (the panel's button, or the row's menu) makes a copy across the scene's X, Y or Z plane or the object's own. Its points flip along
  the axis and every triangle's corners swap so it still faces out; the mask, hidden triangles and face sets stay with their points and
  triangles. A copy across the *scene's* plane stands at the mirror image of where the object does and turns the mirror image of the way it
  does (`combine::mirrored_placement`), so a placement stays a move, a turn and one scale and never needs a reflection. Across the object's
  *own* plane the copy stays where the object is. The copy sits after its source, in its folder.
  **Levels come along.** A level above the one on screen is kept as detail in each point's own frame, and a frame is made from the surface and the
  order a point's neighbours are met in, which a flip changes (it swaps every triangle's corners), so the detail can't be copied as it is. The
  worker builds each level above the screen's as it stands, flips it, and writes its detail again from the flipped surface
  (`multires::mirror_levels`), so raising the copy gives the mirror image of what raising the source gives, to within rounding (a test checks
  it on all three axes, with a mask and a hidden triangle at the top level). The mask's and the hidden triangles' detail are per point and per
  triangle and the order of both is kept, so they go as they are. Memory is the price: it holds the adjacency of a level and of its flipped
  twin at once, so a very dense model with levels above it needs that much more memory on the worker while the copy is made (not measured at level 9 yet). A model whose
  levels carry sculpt layers gets a copy without levels, and the line on landing says so.
- **Keys.** **Ctrl+Shift+M** merges the picked objects; **Ctrl+Shift+X**, **Y** or **Z** mirrors the object in hand across the scene's plane, and
  with **Alt** too across its own (`compose_keys`). None is a brush's letter (see the list above), each says why when it can't, as the buttons do,
  and each is in the button's hover words.
- **Merge** joins the picked objects into the one in hand (or the first of them, which is made the one in hand): every object's points are
  brought into its space, the triangles end to end, the mask and hidden triangles carried over, and each source gets face sets of its own
  (each set it had becomes a set of its own too), so the parts can still be told apart and picked out. It is plain concatenation: two
  overlapping spheres are two shells in one mesh. **Join** (two picked) opens the Boolean panel set to join them into one watertight surface.
  Locked objects can't be merged.
  **Levels are kept when every piece has them**, the same number of levels, on the same one, each level made the same way (Loop or simple),
  and none has sculpt layers or face set detail: each level is then the pieces' levels end to end (`multires::merge_levels`), so every point has
  the neighbours it had, keeps its detail, and the triangles' `made` order and the hidden-triangle detail count on from where the last piece
  ends. A piece brought in with a scale has its detail scaled with it (a length); a mirroring move or a stretch stops the levels being kept.
  Otherwise the levels are dropped, and the line it says on landing says so (undo brings them back). Face set detail stops it because the
  merge numbers each piece's sets again, and detail kept as the xor of two numbers wouldn't mean the same afterwards. The merged object keeps the
  first object's name; the board's question on 74-look had no answer beyond "looks good", so that stays.
- **Folders.** **Folder** puts the picked objects in a new folder, named at once. A folder is only a way of holding objects: it has an eye, a
  solo, a lock and a ghost that work on every object in it (an object is on, soloed, locked or ghosted when its own switch or any folder it
  is in says so; an object's tip says when a folder is why), it opens and closes with a click, and it goes when its last object leaves.
  **Folders nest.** A folder is made inside the folder its objects all share, one dragged onto another's row goes inside it with all it holds,
  and a folder whose objects are all picked goes into the new one whole, not flattened. A folder's switches reach the folders inside it; an
  inner folder's own switch is kept but shows as the outer one's while that is on (its tip says so), and closing a folder closes the rows of
  everything in it. Taking a folder apart lifts what was in it one folder up. A solo wins over a ghost, as it does for an object.
  Objects in a folder always sit together in the list, folders inside it too, at the place of the first (`Objects::normalise`, after every
  change); a folder's `parent` is a folder number, and a loop or a missing parent is put at the top.
- **Drag** an object (or all the picked ones, or a folder with all it holds) to a place between rows or onto a folder's row; a line shows the
  place. Under the last object of nested folders the pointer's place across the panel says which folder is meant: the further right (one step
  of 14 points for each folder, past the icons), the deeper, as far as the folders that end there (`objpanel::drop_at`). A folder can go
  inside another folder but never inside itself or what it holds. Escape lets it go.
- **Each is one undo step.** The step is a mark on the history of the object in hand that changes nothing in it (`History::push_mark`), and
  the scene follows the mark through undo, redo and the timeline (`splitlink.rs`): a mirror's copy comes and goes with it (the way a split's
  piece does), a merge's sources are held away with their histories and come back (the way a boolean's second does), and a folder or a
  move puts the panel's order and folders back (`Objects::layout` and `restore`). A merge also puts the merged mesh on the object's history as a
  topology step, as a boolean does. Eyes, locks, solos, a folder's name or open state and a plain click aren't steps.
- **In the file.** Each object's `props.folder` is its place in the first object's `folders` (their names, whether they are open, their eye,
  lock and ghost, and `parent`, the place of the folder it is inside, always an earlier one since a folder is listed ahead of what is in it;
  solo is a way of looking and isn't kept). A project with folders is version 8, and one with a folder inside another or a ghosted folder is
  version 11; an older Barro refuses either by name rather than show the objects and lose the folders on its next save. One without folders
  stays at the version its objects need.
- **Numbers.** A mirror or a merge is a worker's job and the window pays the swap only (the same as a copy or a boolean). The panel adds no
  per-frame work beyond its rows.

## Gizmo and pose

**B** puts the gizmo on the view, **Shift+B** swaps **Object** for **Pose**. It stands at a pivot (object centre, middle or bottom of the box,
middle of the masked or the free clay, the scene's origin, a point clicked on the clay, or a point clicked anywhere) and has arrows, plane
squares, rings, scale boxes and a middle box, each sized in screen points (120 across, hit within 14 to 16), so it is as easy to take far off as
near and a pen's tip can find it. With it on, a press off its handles turns the view (no stray dents); Ctrl and drag still paints the mask.

- **Object:** a drag sets the object's placement about the pivot (`Delta::placed`); the card draws it there, brushes and symmetry follow, one
  scale for the whole object (the three boxes and the middle do the same). One undo step per drag, or per typed number (`Delta::place`, the old
  placement xor the new, 12 words, so undo and redo are exact and the window carries them out from `Dirty::place`).
- **Pose:** a drag works the active object's points, each by `weight(1 - mask)` (eased with a smoothstep; hidden clay never moves): a point gets
  that share of the angle, the move and the stretch, so a soft mask bends and a hard one hinges. `pose::Session::begin` works out every point's
  share on every core (1 ms on 2.6 million points) and the card is sent them once (10 MB, `Renderer::pose_weights`, binding 3 of the globals'
  group). From then on the mesh isn't touched: each frame is one set of numbers in the globals (`Globals::with_pose`) and `posed` in
  `clay.wgsl` moves each point from where it began (the same maths as `Op::at`, so a drag never drifts and a snapped number lands exactly) and
  turns its normal with it (the bend between held and free clay isn't in that normal, so it's a touch smoother than it will be). Because the
  mesh stays put, the brush ring is left off while a pose is in hand and picking sees the clay as it began; the corner silhouette follows when
  the pose lands. When the pointer is let go `Session::step` puts the points in the mesh about 2 ms of a frame at a time (positions, then
  normals, bounds and the card's pages in order, then the picking boxes); the card goes on posing the pages it hasn't been sent yet (the
  globals say how many points are done, `pose_n`), so nothing jumps, and sculpting, undo and a new drag wait (`swapping()`) for the
  50 to 80 frames it takes at level 9. The undo step is the points as they began, packed like a stroke's. **Pose it** in the panel does the
  whole of it in one go. Escape drops the pose and the mesh was never touched.
- Measured at level 9 (2.6 million points, 5.2 million triangles, lower part masked so 1.56 million move; and with nothing masked so all move;
  busy machine, load 10 or so): the press 28 (half) to 40 ms (all) before, under 1 ms now (the frame it lands in, with the weights sent, 2.8 ms). A frame of a turn,
  window thread: 21.6 ms median (half) and 31.5 (all) before, 0.9 and 1.3 now; the card's own clock 0.71 ms for the posed model, the same as
  the still one. The mesh takes the pose over 40 (half) to 55 (all) frames. Each frame's slice is sized from what the last frame cost as a whole (`app/transform.rs`: `frameclock::slice_budget_ms` on a frame no longer than 8 ms, over the multiple of the slice that frames cost, at most 4 ms), in units of 16 pages for the points, 2 for settling normals and bounds and 32 for the triangles' bounds; the mirror planes' cuts wait while it lands, and the undo step's points are turned over on every core. At level 9 the worst frame is 5.8 to 7.4 ms (6.3 to 9.2 with the bench's wait for the card), median 5.1, where it was 10.9 to 11.1 worst (median 2.7, p95 10 to 10.6).
  Brushes on a moved, turned and scaled object cost what they do unplaced: Draw 0.87 ms against 0.88 and 0.86 (symmetry off), 1.68 against
  1.86 with Local mirror X, fast zigzags 5.3 against 5.6 and 5.7. The globals are 352 bytes now, so each draw's slot is 512.
- **Bend, Twist and Bones** (task 46), the Pose row of the gizmo's panel next to Move. All three go the way a move does: shares sent once, the
  change a few numbers a frame, the card poses the clay (`pose::Deform` is the change: `Rigid`, `Bend`, `Twist`, `Skin`; `posed` in `clay.wgsl` picks by
  `pose_a.w`), the mesh takes it on release a few pages a frame, one undo step. A press on a ring starts them; no other handle does.
  - **Bend** curves the free clay about the ring's axis through the pivot (the new pivot **Edge of the mask**: the middle of the points that have a
    neighbour across half, which for an arm's root is the middle of the ring round it): an arc from the pivot along the free clay for as far as the
    free clay reaches (`Session::reach`), one radius all the way, then straight on at the full angle. A point gets its mask share of the way from
    where it was to where the arc puts it. Not a hinge: a point a quarter of the way along has turned a quarter of the angle.
  - **Twist** turns the free clay about the ring's axis, nothing at the pivot and the whole angle from the far end of the free clay, eased between.
  - **Bones**: joints are put in with **Add joints** (a click puts one in the middle of the clay: the ray goes in, the next hit is the far side, the
    joint is halfway; it joins the lit joint with a bone; Mirror makes its twin across X and the twin's parent is the parent's twin). A joint is a
    turn's pivot and the bones below it follow. The skin (`compute_skin`) is two words a point (four bone numbers a byte each, four shares a byte each,
    adding to 255): a point takes the bones it is nearest, softened by `exp(-(gap / width)^2)` with the width a share (**Blend**, 0.30) of the clay's
    thickness round the thinner of the two bones (so an arm doesn't leak onto the chest, nor the chest into the arm). The distance is **along the
    surface** (`SkinParams::geodesic`, on): a point is its own nearest bone's straight distance, and for the other bones a walk (a Dijkstra over the
    mesh's edges, one per bone, in parallel, each starting from the points on the edge of that bone's clay and going on only as far as a weight could
    still be worth anything) from there, so a hand held against a thigh doesn't take the thigh's weight whether the model has face sets or not. Where it
    has them a bone also belongs to the sets most of its nearest points are in and a point takes only its own set's bones and the ones touching them.
    Then the shares are averaged with the neighbours' **Smooth** times (2; a point listens only to neighbours in its own face set, so a seam cut on
    purpose stays). It is made on a worker the first time a ring is pressed
    (and again when joints came or went or the mesh changed) and the press that asked for it is spent. The card holds those words in the pose's buffer
    (binding 3), then the bones (48 at most), written each frame (`Renderer::pose_weights`): either their matrices (a row a vec4, linear blend skinning)
    or **dual quaternions** (`pose::Dual`, two vec4s a bone; **Keep volume** in the panel, on by default, `Deform::Skin(mats, Blend)`, `pose_b.y` for
    the card): the turns and moves of a point's bones are blended as one, so a raised arm doesn't pinch the chest or shrink the shoulder; `Skin::at` and
    `skinned` in `clay.wgsl` are the same maths (`gpu_a_bend_a_twist_and_bones...` draws both blends and checks them against the mesh). The mask
    is not used by bones. On release the joints land with the clay (`Skeleton::apply_turn`) and the xor of what moved rides in the same undo step
    (`Delta::skel`, carried out by `carry_out_skeleton` from `Dirty::skel`). **Rest pose** goes back to where every point stood when the skin was
    made, less what the bones did to it (so what was sculpted since stays), through the same few pages a frame. The skeleton is shown only in Pose
    mode with Bones, and belongs to the object it was made on. Saved in `HEAD` (file version 9, only when there are joints) with each joint's name,
    roll, rest place and turn from rest, and in two chunks of their own, `skns` (the skin: two words a point) and `skrs` (where every point stood at
    rest, only when the joints are away from it): small-letter tags, so a Barro from before skips them and makes the skin afresh. A reopened
    project takes its skin up once the skeleton's object is in hand (`skel_adopt`, only when the point count still fits), and **Rest pose** goes back to
    the true rest, not the posed shape. Which points were sculpted since the skin was made goes in a chunk of its own too (`sksc`, a bit a point, only while
    the joints are posed), so Rest pose is as exact after reopening as before; a file from before it counts every point as sculpted, as it did.
  - **Joints** (task 94): a press on a joint takes it, and dragging it puts it in the middle of the clay under the pointer, as a click would (its twin
    at the mirror image; only over the clay, and only at rest, since a joint moved under a posed skin would leave the skin and the clay disagreeing;
    Esc puts it back; `Skeleton::move_joint`). The skin is made afresh on the next turn. A joint has a **name** (empty: `auto_name`, from where it sits:
    root, spine, neck, head up the middle, shoulder, elbow, wrist above the root and hip, knee, ankle below it, each `.L` for +X or `.R`; typing one
    names the twin the other side's) and a **roll** (degrees, about its bone): with **Local** on, the rings stand in the joint's own frame (`Skeleton::frame`:
    Y along the bone, turned by roll, and carried by the joint as it turns). **Names** writes them beside the joints.
  - **Weights** (task 93): **Show weights** tints the clay (blue none, through green and yellow, to red all) by how much of one bone each point
    follows: the bone under the pointer, or with **Brush** on the lit joint's bone. The card is sent one number a point in the pose's buffer (the kind
    5 of `pose_a.w`, `heat` in `clay.wgsl`), and only the pages the brush changed after that (`Renderer::patch_pose_weights`; the view is told to draw
    again, since its globals are the same). The brush (`src/app/skinpaint.rs`, `skeleton::paint_words`) gives the lit bone a share (**Strength**) of each
    point under it, by a smooth fall to the edge of **Size**, walked along the surface (`geodesic::Reach`) so it stays on the limb, and the other
    shares give way in proportion; **Take away** does the reverse; **Undo stroke** in the panel takes back up to 24 strokes (they are not in the
    history). The skin is saved with the project, so painting is kept (with a bit a point of where the brush has been, `skpt`). **Remake skin** (or changing Smooth,
    Blend or Along the surface, or a joint moved) makes the skin afresh, and when weights have been painted it asks first (`skel_ask`): keep the painting (laid over the new
    skin point by point, when the bones are the same ones), drop it, or cancel. Either way it is one history step, **Remake skin**: the history holds the old skin and the
    new one (`WeightXor::swap`), so Ctrl+Z gives back the painted skin with the settings it was made with, and Ctrl+Y the new one.
  - Measured again with tasks 93 and 94 on the starter man subdivided twice (2.7 million points: the figure is denser now, so three levels is 10.9 million;
    machine quiet, the pairs run back to back, 90 frames of turning both shoulders): the skin on the worker 37 and 39 ms through the air, 160 ms along the
    surface, 170 and 182 ms with two rounds of smoothing (the walks are most of it; at 10.9 million points 0.7 to 0.8 s, the window's frames meanwhile
    0.4 ms median, 3.7 worst). A turning frame on the window (the bench's wait for the card taken off) is 5.2 ms median either way; the card's own clock
    median 2.1 and 2.4 ms with linear blending, 2.3, 2.7 and 2.8 with dual quaternions (the difference is inside the run-to-run spread on a shared card);
    release worst 5.5 to 6.0 ms linear, 5.5 to 6.8 dual; rest pose worst 5.5 to 6.0 linear, 5.8 to 7.0 dual. Nothing per frame was added: the bones'
    two vec4s a bone replace the three, and the weight view is one number a point sent once (and a page at a time while the brush works).
  - Measured on the starter man subdivided three times (3.0 million points, a level 9 sphere's worth; machine quiet): the skin of 16 joints and 15
    bones 42 ms on the worker (85 ms from the click, the window's frames meanwhile 3.7 ms); taking hold 1.4 ms, the press frame sends 26 MB; a frame of
    turning both shoulders 4.8 ms median, 5.9 worst on the window, 4.0 median and 5.5 worst on the card's own clock (a sphere's mask pose draws in
    0.74 ms still); the mesh takes the pose over 62 frames, worst 7.3 ms without the card's wait; the rest pose over 65 frames, worst 5.8 ms.
- Snapping with Ctrl: a round grid (a power of ten times 1, 2 or 5 near a quarter of an arrow), 15 degrees, tenths of scale.

## Undo

- **A step:** a stroke or mask operation ends as a list of vertices with the bits of the old value
  xor the bits of the new (`history::Delta`). Applying it to either side gives the other, exactly, so
  one list serves undo and redo and a hundred round trips never drift the model. The step on top of
  each stack stays like that; every other is packed on the `history` worker (sorted by vertex, byte
  planes, lz4), about 0.3 of the plain floats. The step under the top is unpacked in the background
  as soon as the top one is used, so undo and redo are the same loop over the vertices as before.
- **The budget:** all steps together stay inside it, the oldest let go first, the newest always kept.
  Unset it is an eighth of the machine's memory between 512 MB and 4 GB (a gigabyte where memory
  isn't read; only Linux reads it). Right-click **Undo** to pick 256 MB to 16 GB; it's kept in
  `history.json` in the config folder. Hovering **Undo** and the cost overlay say how much is used.
- **Topology steps, for later tools:** a remesh, a multiresolution level or dynamic topology hands
  `History::push_topology(MeshData::of(&before), MeshData::of(&after))` (or the data it already has,
  moved in) after it swaps the mesh. The worker packs both sides in chunks of 65 thousand points or
  triangles (a chunk the same on both sides is kept once). Undo builds the other side's `SculptMesh`
  on the worker and `BarroApp::history_frame` swaps it in (`install_built`); while that runs
  (`History::busy`) sculpting waits and the model stays as it is. Any per-vertex layer a tool adds
  has to travel in `MeshData` too.

- **The timeline:** every step carries a short name (`History::label`, the brush for a stroke) and the stacks read oldest
  first as one timeline, `position()` steps done of `len()`. `History::goto(place)` sets a goal and `update` walks to it,
  undoing or redoing as many steps a frame as are ready and fit in 2 ms (`WALK_MS`) and a few thousand points, so a drag on the scrubber never
  holds the frame. While walking, the top few steps of each stack are kept as floats (4 ahead, 6 behind), so the worker
  unpacks ahead of the window and turning round costs nothing; when the walk ends they pack again. A new goal replaces the
  old one, so dragging back and forth builds no queue; a topology step on the way is built on the worker and swapped in
  (the next frame takes the steps after it, never the same one, or they'd be applied to the mesh being replaced).
- **Big steps in slices:** a step with more points than a walk's frame allows is taken a slice of its points a frame
  (`Delta::apply_part`; every change is an xor, so slices commute and a slice done twice is undone). `Partial` remembers how far
  the step on top has got; turning round, stopping on a place or asking for a key's undo puts back what was taken or carries on,
  and `History::busy` is true meanwhile so no stroke begins on clay that is half one state. A frame takes as many points as the
  window has found fit in the time the frame has to give (`note_cost` learns a point's cost from the last walk frame, between 4
  and 160 thousand; `note_frame` sets the time: the interval `FrameClock` reads off the window's frames, less the rest of the
  frame's work and a quarter of the interval, never under 2 ms; a dynamic topology step's triangle slice scales with it;
  `BARRO_WALK_VERTS` fixes the count for the bench, `BARRO_FRAME_MS` the interval).
- **The pins:** `History::pin(snap)` takes a `PageSnap` of the points from the same page cache a save uses
  (`files.pos_cache`), so the window copies only the pages that moved since the last top-up and the worker joins them, packs them
  with the same byte planes and lz4 as a step (about 0.75 of plain) and hands the plain points back for the brush. Up to four are
  kept (the oldest goes for a new one, or when the pins together would take over half the budget), each counts in the budget;
  one is chosen for the brush (`select_pin`), a single pin is refused with a reason when it alone would take over half the budget. It is not saved
  with the project (undo isn't either, and a snapshot of every point would double a file). `pin_points(want, mesh)` hands the
  History brush the plain points while the brush is in hand and lets them go when it isn't (the unpack is on the worker, 74 ms at
  2.6 million points); it says why it can't: no pin, still unpacking, or the topology changed. Topology is a number
  (`History::topo`) that every remesh or level changes, undone or redone, so undoing back to the pinned mesh brings the pin back
  into use. The brush (`Stroke::history_moves`) draws each point under the dab towards its pinned place by the falloff times
  the strength (half the gap at full strength and full falloff), skips masked and hidden clay, follows Topological, and is
  one undo step like any stroke. Backface and cavity or peaks auto-masks don't apply to it.

- **One timeline (`journal.rs`, `working.rs`, `app/timemachine.rs`, `app/undo.rs`, task 186):** Ctrl+Z walks everything done in the order it
  was done, across objects: strokes and the typed pushes (each object's own history), picks, objects added and deleted, the Objects
  panel's eye, solo, lock, ghost and names, the pictures and plate (`Swap`), and now the work in hand that isn't clay. The journal holds marks,
  not data. **Settings** (`Mark::Settings`, a before and an after `Working`): the tool, radius, world size, each brush's strength, falloff,
  tip, spin, taper and spacing, auto-masks, symmetry, paint colour, the layer in hand, the face set in hand, Lock plane, Trim, the curve
  panel's With, Blend, Mirror, Axis, All the way through and Every point, and the Gizmo and Pose toggles. **Curves** (`Mark::Curve`: the
  kind, the object it was drawn for, and the curve before and after, `curvetool::State`). Both are found by looking once a frame
  (`timemachine.rs`, about 4 microseconds, nothing that grows with the mesh: the brushes' shapes are shared by `Arc` with the last copy until
  one changes, the curve states with the marks beside them), and a change is noted only once `calm`: no pointer button, key or scroll
  down, no stroke or Q adjust in hand, so a slider held down, a point dragged round or a key held for repeats is one step; a press of
  Undo or Redo counts what came before it first. What the journal, a step's walk or **Make it clay** puts back is told to it
  (`saw_settings`, `forget_curve`), so it isn't taken for a new change; the layer is the object's own, so coming to another object isn't a
  change of it. New work, a setting included, drops the redo. Folder open or closed, pictures and exports, and preferences are not steps;
  the camera is never a step, but every mark keeps the view it was made in and carrying it out, either way, glides the camera back to it
  (`Pose`, `OrbitCamera::recall`). Subdivision up and down stays a step of the clay, as before. **Make it clay** notes the curve's last
  change and any setting before the new object comes in (`timeline_flush`), then takes the curve and the tool away without a mark of
  their own; undo of the object puts both back (`curve_unmake`), and the next press walks the curve's points. A stroke remembering its
  own settings, and reopening a made curve, shape or boolean to change it, are task 187.

## Levels

**Levels** in the top bar subdivides the whole model (Ctrl+D, or Ctrl+Shift+D to keep the shape) and steps between the
levels (D up, Shift+D down), and can delete the levels above or below the one you're on. Work big at a low level and fine at a high one: what you did high up rides along when you step up
again, turned and stretched with the surface, so a change made below never spikes the detail above.

- **Loop, not Catmull-Clark.** Every brush, the pages, picking and the files are triangles, and Loop keeps
  them (four to a triangle, so a level is one step of the sphere's own detail, 20 * 4^n). Catmull-Clark on
  triangles makes quads that would have to be split back. Loop gives the same smooth limit surface where the
  mesh is regular and has an open-edge rule, so an imported mesh with holes subdivides too. A mesh with an
  edge shared by three triangles, or a point where the surface pinches, is refused with that reason.
- **Simple, for keeping the shape.** Loop softens (a corner rounds, a thin shape shrinks a little each time). A level made
  with **Simple subdivide** (`Rule::Simple`) leaves every point of the level below exactly where it is and puts each
  new point halfway along its edge, so the surface is the same surface cut finer. Each level remembers its rule, since
  stepping up and down has to use the one that made it; a level made the simple way steps down to the very points it
  came from (no reduce rounds, nothing averaged) and up again exactly. Loop and simple levels stack in any order.
- **What's kept.** The window always holds one level as an ordinary mesh, so the brushes, the pages and the GPU
  path are as before. The levels above it are kept as detail: each point's offset from where the smoothed
  level below puts it, in the point's own frame (a direction along the surface, one across it, the normal),
  taken from the smoothed level below. Stepping up smooths the level you're on, then puts the offsets on in the
  frame that surface has now. Stepping down reduces the level to the one below (eight rounds of correcting the
  lower points until their smoothed surface runs through the higher ones, which converges, so a big change made
  up high shows below too) and writes the offsets from the points that were on screen, so down and back up is
  exact to rounding (about 1e-6 of the model's size).
- **Memory.** A level takes memory only when made. Per level above the one on screen: 12 bytes a point of
  detail, 16 of parent, and the triangles; the mask adds 4 where anything was masked. 5.2 million triangles
  held as levels cost about 80 MB beside the mesh.
- **Per-point layers.** The mask is the only one today: it goes up with `multires::prolong` (kept points copy,
  new ones average their edge) plus a stored difference, and down by keeping the kept points', so it's exact
  too. Another layer needs the same two lines, a `MeshData` field and a layer in `BarroApp::snapshot`.
- **Where it runs.** `multires::subdivide`, `raise` and `lower` take a `Source` (a copy of the points, the
  shared triangles and adjacency, the mask) and give back a finished `SculptMesh` carrying the new stack
  (`mesh.multi`). `app/levels.rs` runs them on a worker with half the cores (its own rayon pool, so the brush's
  never waits behind it), takes the model the way a save does (shared pages, nothing copied on the window's
  thread), and hands the finished mesh and both sides to `History::push_topology`, so a step undoes and redoes.
  `MeshData` carries the stack too, so undoing a step brings the levels back with the mesh.
- **Getting it to the card.** A topology swap used to upload the whole mesh in the frame that swapped it in.
  `Renderer::begin_stream` and `pump_stream` make the new buffers up front and fill them a slice a frame (up to 4 MB and
  2.5 ms) while the old level stays on screen, then swap them in together. The slice goes through two upload buffers kept
  mapped for the life of the window (`Uploads`) and is copied on the card, not through `Queue::write_buffer`: that asks the driver for fresh
  staging memory whenever the last frame's was let go, and the first 4 MB of it cost 11 to 17 ms in one write, whatever the slice.
  Every whole-mesh swap (level steps, remesh, decimate, undo of a topology step, **File > Open**, a new model, an import, a copy
  of an object, a shape) goes through `BarroApp::install_mesh` or the parked-object path (`scene_upkeep`), builds its pages, normals,
  adjacency and save pages on the worker, and leaves the old model on screen (not drawn again) until the new one is whole. The old mesh is let go of
  on a thread only once the card has the new one (`graveyard`): giving 600 MB back to the system while the window asks for its first
  fresh pages made that frame four times slower. Sculpting and undo wait for the worker and for the
  stream (`BarroApp::swapping`). Undoing or redoing a remesh uses the same path, and so do **File > Open** and
  **File > New**; since those are a different model, the old one isn't left on screen while the new one comes
  (`Renderer::hide`). `BARRO_NO_STREAM=1` sends the lot in one frame, as they used to.
- **Deleting levels.** **Delete higher levels** drops the levels above the one on screen and the detail in them;
  **Delete lower levels** drops the ones below, and the level on screen becomes the lowest (the levels above it still
  step up, since each remembers where its points came from in the level before, which stays). Either one that leaves a
  single level leaves no stack (`multi` is `None`). No point moves, so there is no mesh to swap or send to the card:
  the worker (`app/levels.rs`) only makes the two sides for `History::push_topology` (chunks the same on both sides are
  stored once) and the window takes the shorter stack. It undoes, and undo keeps the dropped levels until it needs
  the room, so the memory comes back when the step is let go or the file is saved and opened again.
- **Saved.** Levels are in the `.barro` (`MRES`, `MPAR`, `MTRI`, `MDET`, `MMSK`, see `io/barro.rs`); a file with
  levels is version 2, one with a simple level is version 4 (`simple` in `MRES`; 3 is for hidden triangles), a plain one is still version 1.
  Exports are the level on screen.
- **Not done yet:** a crease-keeping subdivide and a quad pipeline. The reduce of a lower level from a higher one is the same fixed matrix throughout, so a
  sharp crease sculpted high softens a little when you step down, then comes back from the detail.

## Remesh

**Remesh** in the top bar rebuilds the whole model as one even, closed mesh from cells of a size you set (Ctrl+R).
It is for after heavy pulling has stretched the triangles, or to make the mesh even before sculpting on.

- **The size, shown where it applies.** While the size slider is held, or V is held (drag on the model with V to
  change it), the voxel grid is drawn on the clay: lines where the surface crosses the grid's planes, lined up with
  the origin, so they are the very cells the remesh samples. Where cells would be under a few pixels the lines fade
  into a tint, which says "finer than you can see" without shimmer. The shader costs one branch on `g.grid.x`
  (`voxel_grid` in `clay.wgsl`); the view is redrawn only when the size changes, as for any uniform.
  The menu says about how many triangles it will make (`remesh::estimate_tris`: surface area over size squared, times 3.0,
  within about 15 percent on a sphere and a bumpy blob).
- **The work (`remesh.rs`).** A lattice of points a voxel apart, in blocks of 8 by 8 by 8 found through a dense table of
  blocks, made only within 1.8 voxels of the surface (every corner of a cell the surface goes through is within 1.73).
  Triangles are listed against the blocks they reach and sorted by block; each block takes the nearest triangle of each
  of its points from its own list, alone, so it splits across cores with nothing shared. The sign comes from the nearest
  feature's normal (the triangle's when the nearest point is in its face, else the angle-weighted normal of the vertex
  or edge), which stays local: a flaw in the old mesh spoils the voxels beside it only. An inside-out mesh is turned the
  right way round (by its signed volume). Then surface nets: a point in each cell the surface goes through, a quad for
  each lattice edge it crosses, cut along the shorter diagonal. One point to a cell is a manifold only where no cell has two
  sheets through it, and the scans touch themselves (toes, lips, lids), so before the points are made `repair_field` puts the
  field right: at a checkerboard face or two lone opposite corners (`critical`) the outside corner nearest the surface turns
  inside, so the sheets join (the surface moves less than a voxel there); where the nearest-normal sign flips between neighbours
  far from any surface (a scan that crosses itself) the corners the field never reached are filled in by their neighbours' sign,
  so every quad has its four cells, taken back if it would only move the break. `blend.rs` does the same. Without it a remesh of
  a starter left 20 to 126 doubled edges and, on the stylised ones, open ones. That fill only held to about 220 voxels along, so
  the cause is put right as well: when a closed scan has a step of one voxel between two points both clear of the surface (over half a
  voxel from it) that goes from inside to outside (`has_far_flips`, a millisecond at level 9), `sign_by_winding` signs the field again
  from the winding number: the clear points join into lumps by single steps (which can't cross the surface), each lump takes the side the
  number says at its farthest point, and a point at the surface keeps the nearest triangle's side unless the number is sure (more than 0.2
  from a half) of the other. So the overlapping parts of the stylised figures and the child come out as their union, with no skin left
  inside, closed and manifold at every size to 400 voxels along. A blend does this to each model's field, and asks the winding for
  the sign of the points it gets from the tree of boxes.
- **What goes across.** Every new point keeps the old triangle nearest it and the weights of its corners (`Carry`).
  Three calls cover any per-point layer: `remesh::carry` (the mask: blended and kept between 0 and 1), `carry_blend`
  (any layer of numbers that blends, `stride` numbers a point, so colour is stride 3 or 4, unclamped) and `carry_nearest`
  (anything that can't blend, a face set id or a flag, of any type: each new point takes the nearest old point's value,
  so an id is never made up from two). A test carries a dummy colour, weight and id layer through a remesh. The window's
  worker builds the mask now (`app/remesh.rs`); face sets and colour, once they exist, are one more call there plus
  their `MeshData` field.
- **Levels.** A remesh makes a new mesh, so the subdivision levels go (`multi` is `None`). The menu says so, and Ctrl+R on
  a model with levels asks first. Undo brings them back, since `MeshData` carries them.
- **Holes.** The sign is local, so on its own a hole in the old mesh leaves the remesh open there (and a wrong-signed seam
  on a flat face, where the nearest normal says nothing). So next to a hole the sign comes from the **winding number**
  (`winding.rs`: the sum of the solid angles of every triangle over 4 pi, which is 1 inside, 0 outside and fades through
  a hole instead of jumping, so "over a half" still says inside across it). The triangles that touch a hole (a point whose
  neighbours outnumber its triangles) are found first; they reach 4 voxels instead of 1.8, so the field crosses a hole
  up to about seven voxels wide and the cap forms where the number crosses a half; a point whose nearest triangle is one of
  them takes the winding sign, every other point the local one. The winding is a tree over the triangles (Morton order,
  leaves of 4) where a branch twice its radius away stands in as one dipole, so a query is a few hundred node tests, not a
  million-triangle sum. A closed mesh has no such triangle, builds no tree and costs what it did. A hole wider than about
  seven voxels stays open (a bigger voxel closes it). `BARRO_REMESH_SIGN=local` turns it off, for comparing.
- **Keep sharp edges.** The mean of a cell's crossings rounds every edge and corner off: on a cube of side 2 the
  corners come out up to 0.88 of a voxel in and the edges up to 0.5, depending on where they fall in their cells (the
  half voxel snap back to the old surface hides it when the mean happens to land close, 0.1 at some sizes). The **Keep sharp
  edges** box in the **Remesh** menu (`Remesh::sharp`, off by default, `remesh_opts`) puts each point at the least squares
  fit to the old surface's planes at the cell instead, the way dual contouring does (`qef_point`). The planes (task 165; task
  159 took them from the cell's lattice edges) are the old triangles that reach the cell's box: each block bins its triangles by the cells
  their bounding boxes touch (`cell_bins`), and a cell clips each (`clipped_middle`) to its box, keeping the middle of what is inside and
  the triangle's unit normal. Triangles facing within 15 degrees of each other are one plane (`cell_planes`, at most eight), so the
  hundreds of small triangles of a finely sculpted face weigh what one big triangle of the face across the edge does. The three by three
  system `sum(n n^T) x = sum(n n^T p)`, taken about the mean of the cell's crossings, is
  split into eigenvectors by Jacobi turns, and any whose eigenvalue is under a tenth of the biggest is dropped (`SHARP_CUT`):
  a flat or gently bent patch has one direction of normals so keeps the mean, a crease has two and goes to the line,
  a corner has three and goes to the corner. The point may go half a voxel outside its cell (`SHARP_REACH`; the quads join cells,
  not places, so the mesh stays closed and manifold), a cell more than a voxel and a half from any old triangle (the cap of a hole)
  keeps the mean, and the half voxel snap runs after as before. Measured on a cube at five voxel sizes the corners and edges come out
  within 0.000 of a voxel (the default 0.085 to 0.88), on a box turned off the lattice the volume is 0.9988 of true against
  0.9891, and on a sphere nothing moves (same points to the last digit at 0.14, 0.07 and 0.035). Closed, manifold and the
  same Euler number as the default on every starter figure at 48 to 260 voxels along, on balls that cross and on a
  box with holes.
  **Ripples on a turned cube (task 165).** The first version still rippled on a cube turned 35 degrees about the vertical and 25 about
  the horizontal (22 voxels across, 3 places against the lattice): a point on the edge in most cells and a dent of 0.25 to 0.43 of a voxel
  between, the mean off the surface 0.02 to 0.03 but the worst 0.3 to 0.43, corners 0.3 to 0.48. Two causes, each needed (alone they leave
  0.25 to 0.43): the planes came from the crossings of a cell's own lattice edges, so a cell the crease only clipped the corner of heard
  one face and put its point on it, and the next cell's was on the other, and the triangle between them cut across the crease (the old
  crossings were also looked up among the eight triangles nearest the cell's corners, which near a crease are not always the ones the edge
  goes through); and a crease that ran beside a cell instead of through it had its point clamped to the cell's box, up to half a voxel from
  the line, in a different direction in each cell. Taking the planes from the triangles that reach the box and letting the point reach half a
  voxel out make the edges straight to under a fiftieth of a voxel (worst 0.000 to 0.021 at 22 and 40 across, for the cube and for a box of
  2 by 1 by 0.6 with a 45 degree bevel on one edge, three places each), corners within 0.03, volume 1.0000, a point on the true edge in
  1.4 to 1.6 of every voxel of it, and faces flat (every point on the old surface, 0.000); a ball is the same to the digit as before.
  The folded edges (a pair of triangles turned more than a right angle from each other) on the shipped figures are 1.0 to 2.6 times the
  default's at 48, 83 and 140 voxels along (a few hundred of 20 to 170 thousand edges; the first version, 1.0 to 1.9 times): the thin parts
  (ears, fingers, lips) put a second plane in a cell. The default path (sharp off) rounds an edge by 0.33 of a voxel on average and its worst
  is 0.6 to 0.8: the mean of the crossings, then the half voxel snap to the nearest old triangle, which near an edge picks face A in one cell
  and face B in the next, so rounding with a zigzag; there is no cheap cause to take out (less snap rounds the corner more), so it is as it
  was, and Keep sharp edges is the answer.
  Shaded from points averaged across the edge, those straight edges still showed as wavy bands along them, so a remesh with Keep sharp edges
  turns the smooth angle (View > Smooth angle) on at 40 degrees when it is Off, and says so; one set already is left as it is.
  It runs on the same worker with the same pool; on a 1.3 million triangle model (level 8 sphere with bumps) the sharp remesh costs
  a little more than it did (the bins and the clipping), on a busy machine (load 6 to 12 on 24 cores): at 0.02 (99 thousand triangles) 209 and 215 ms
  against 184 and 176 default (178 and 187 sharp against 183 and 175 before), at 0.01 (396 thousand) 419 and 440 against 347 and 387 (361 and 356
  against 329 and 334 before), at 0.005 (1.58 million) 1.64 and 1.52 s against 1.58 and 1.49 (1.17 and 1.30 against 1.14 and 1.35 before), so
  0 to 20 percent over the default, the most at the smallest models (`cargo test --release remesh_timing -- --ignored --nocapture` runs them back to back).
- **Skin inside another shell.** Two closed objects put into one mesh without a boolean (a body and a head merged) each carry their skin on
  inside the other. The field is the distance to the union's surface, so that buried skin only does harm: the nearest triangle of a point
  near the crease was often a buried one (the point snapped in towards it, and carried its mask and colour), and with Keep sharp edges the
  fit took in its plane. `bury` (`remesh.rs`) finds it first, for a mesh with two shells or more (a union-find over the corners) whose boxes
  meet: the winding number of the whole mesh at a point a tenth of a voxel off a triangle's outer side, at its three corners and its middle, is 0
  where the skin is in the open and 1 or more where another shell wraps it. All four inside is buried, and the triangle is left out of the
  block lists altogether (distance, sign, planes, snap and carry all work from them; indices still point into the old mesh); some inside
  is a triangle that crosses the crease, which stays in (it is real skin up to the crease), but a point is not snapped to a place on it that
  is itself buried. A mesh of one shell, shells that do not meet and a mesh with holes build no tree and cost what they did (the
  union-find is linear, too small to measure on a level 5 ball, 5.2 ms against 5.7). Two balls (body 1, head 0.75 at 0, 1.2, 0.2, level 5, 41 thousand triangles, 15
  percent of them buried and 1 percent crossing) cost about 18 ms more of 46 ms at 0.04, the tree and its 160 thousand queries. Worst
  distance of a new point from the union's surface (voxels): rounded 0.04 and 0.26 at 0.04 and 0.07 before, 0.10 and 0.21 after; Keep sharp edges
  0.47 and 0.50 before (8 and 26 points over a quarter of a voxel) and 0.010 and 0.011 after (none); edges folded over a right angle
  fell from 30 and 28 to 8 and 10 with sharp on. Tests: `the_crease_of_two_merged_balls_lies_on_the_unions_surface`,
  `the_crease_circle_of_two_merged_balls_is_followed_smoothly`, `buried_skin_is_found_only_where_shells_overlap`.
- **Where it runs.** `app/remesh.rs` takes the model the way a save does, runs `remesh::remesh_opts` on the levels pool (half the
  cores), reports progress and watches a cancel flag between blocks, builds the finished `SculptMesh` there, and hands it
  and both sides to `adopt_mesh` (shared with a level step), which swaps it in, pushes the topology step and starts the
  8 MB a frame stream to the card. Sculpting waits for it (`BarroApp::swapping`).

### Quad retopology (`retopo.rs`, `retopofield.rs`, `app/retopo.rs`; task 156)

Remakes the model as a game-ready low-poly mesh of clean quads, automatically. **Remesh > Quad retopology**: how many quads, whether the loops follow face set borders
and sharp edges (and how sharp), whether to lean along the curve, how much finer under the mask, and a density multiplier for each face set (an eye or a mouth wants more
than a cheek). Barro is triangles throughout (pages, picking, Loop levels), so the result is a triangle mesh and **each quad is kept as a pair of triangles**: `Quadded::pair`
says which triangle is whose other half (`UNPAIRED` for a triangle that stands alone), `Quadded::quads()` reads the quads back as four points each and `loose()` the triangles
left. The pairing goes with the mesh (`SculptMesh::quads`, a `retopo::Quads`: the pairing and the triangles it is of) for as long as the model keeps those triangles (a stroke only
moves points, so it lasts through sculpting; a step that changes the triangles drops it, which `Quads::holds` says by the list or by comparing them; an undo or redo of the retopology
step itself rebuilds the mesh from the step and leaves it behind). `BarroApp::quad_pairs` reads it. One undo step ("Quad retopology"), mask, colour, face sets and hidden carry across.

The pipeline is Instant Meshes' (Jakob et al. 2015) with a simpler extraction; nothing here touches the GPU:

- **Fields** (`retopofield.rs`). A 4-RoSy direction field and a field of lattice positions a quad's width apart, smoothed by Gauss-Seidel on a hierarchy (points paired off
  with the neighbour they face most, 40 sweeps on the coarsest level, 6 on each finer one; coarse to fine, directions then positions). A point takes the neighbours'
  directions, each turned to the quarter turn that suits it, and the nearest lattice nodes of their lattices. **Feature lines** are hard constraints: the direction runs
  along the line and the line is cut into equal parts (`space_chains`) whose nodes the position field is held to, so the lattice beside a line lines up with them. A line
  (a border between face sets, a crease, a guide) is **made smooth first** (`evened`, task 166): resampled ten times a lattice step and averaged over a step three times over, with what that takes off the
  bends put back (so a circle keeps its radius), because a border carried across a remesh steps along the model's triangles by a voxel or two and a line a third as long
  again would have a third as many nodes again, a zigzag in the result (an eye's iris came out 90 edges round for the circle's 46). A model's own rim is held to exactly and
  not smoothed. A line is cut at a corner where the smoothed line (over 1.6 steps) turns by more than 50 degrees over a lattice step, at the point that turns most on the
  line as it was, and a corner always has a node; a loop that goes round in fewer than 8 steps is a round thing with no corners, and a bigger one has to turn by 50 degrees
  more than half what a circle of its size does. A closed line has at least a ring of 8 nodes (`MIN_RING`), and one of fewer than 8 steps round (a small pupil) makes the
  lattice finer round it (`finer_round`: the ring's own step at the line, back to the model's over two steps), so its ring has its edges and the quads beside it are its size;
  one shorter than 2 steps (a single stray triangle of another set) is let go of.
  Feature lines are the borders of face sets and of what's hidden, the rims of holes and creases past the crease angle (45 by default). **Curvature** is a soft prior:
  the shape operator is fitted to each point's ring, and where the two principal curvatures differ by more than 0.4 of a lattice step the direction leans along the larger
  (capped at 0.3 of the pull), so a ball and noisy clay have no say and a limb or a ring does. Density is a lattice spacing per point (`edge / density`), where the edge
  length comes from `sum(area * density^2) / target quads`.
- **Sites.** Each point votes for the lattice node nearest it; points that agree (nodes within 0.3 of a step) are one site, at the mean. The feature lines' nodes go in first,
  every one a site; lattice sites within 0.6 of a step of a line are left out, and any two closer than 0.45 of a step are one.
- **Cells and the dual.** Every point is given to the site nearest it, grown outwards from each site's seed (best first, so a cell is one lump); a stretch further than a step
  from its site gets a site of its own (up to three rounds). A triangle of the model whose three points are in three cells is a triangle of the result (the Delaunay dual,
  wound as the model is). `repair` mends it: a triangle twice is one, an edge claimed twice one way keeps the roundest, holes are capped by cutting ears (shortest new
  edge first, none that repeats an edge), a point two fans meet at is split. A closed model comes out one closed manifold skin; the rim of an open one is left open.
- **Quads.** Triangles pair with the neighbour that makes the squarest quad (corners within 42 degrees of square, flat within 53 degrees of each other, the same face set;
  pairs up to 62 degrees count only when nothing better is left), best first, then single augmenting paths (depth 3) move a partner on to give a lone triangle one.
- **Settling.** Three rounds of: pair, move each free point to the mean of its neighbours (not across a quad's diagonal) and back onto the old surface (never into a fold),
  flip every edge that isn't Delaunay (same set, same side), pair again; then four more rounds of settling. Points on a feature line stay.
- **Face sets and the rest.** A new triangle's set is its region's: the points off the lines are joined by the edges between them into regions, and a region is the set most
  of it lies in (one plainly in two, where a line has a gap, goes point by point), so a border is exactly the line of points on it. Close to a border (within three
  quarters of a step) a point's set is told by **which side of the smoothed line it is on** (`Rail`: a sample every tenth of a step along each border, with the sets to its left
  and right, read off the model's own border edges as the triangles that run along and against the way the line was walked), not by the model's own jagged border, and the same
  for a triangle all of whose points are on lines. A quad is never across a border. Hidden bits go by the old triangle nearest each new one; the mask and colour by where
  each new point sits on the old surface (`Carry`).
  Measured on the Eye shape (iris 35, pupil 14 degrees, face sets 1, 2, 3) at 2000 quads with the defaults, task 166: the shape's own mesh (15120 triangles) gave 46 and 16 edges
  round the iris and pupil before and after; made clay by Remesh at 14800 triangles it gave **90 and 24 edges** (1.59 and 1.32 times the circle's length) before and **47 and 17
  edges** (1.00 and 1.02) after, the points on the model's own border to within 0.16 of an edge (they were on it, on its steps), 97 per cent quads either way, 0.06 s. A pupil of 5
  degrees (6.7 steps round) was 6 edges and is 8; one of 3 degrees is 10.
  In the window the borders still looked toothed until a point's drawn set (`faceset::dominant`) was made the biggest number among its triangles rather than the one most
  of them are in: on quads the count flips from point to point along a border as the diagonals turn, so the tint's fade did too. Test: `a_border_point_is_drawn_in_the_bigger_set_whatever_the_count`.
- **For the game export.** `retopo::quad_copy(pos, tris, target, ctl)` works on slices and gives points, triangles and the pairing; `retopo::QuadLow` is a
  `baking::LowMaker`, and the **For baking** dialog has **a quad retopology** (quads for each object) among the low's sources. The export's `Piece` carries the pairing (`pair`,
  empty for none; `Piece::tidy` renumbers it, and a pair a face-set split cuts apart is two triangles on their own), and the glTF writer puts each pair's two triangles next to each
  other (`retopo::paired_order`), since a glTF has no quads.
- **Kept past the window (task 161).**
  - *The file.* A `.barro` chunk `qpar` (per object, after `FSET`): a `u32` a triangle, its other half or `FFFFFFFF`. A small-letter tag, so a Barro from before it skips it, and no
    version bump (the project's version is what its mesh needs, as with `thmb`); the cost of that is that an older Barro opens it as triangles and loses the pairing on its next save.
    Written only when `is_pairing(tris, pair)` (right length, mutual, each pair sharing an edge run opposite ways); read the same way, a chunk that doesn't fit leaves the model as
    triangles instead of refusing the project. `Scene::pairs` carries it, `object_snapshot` takes it from `mesh.quad_pairing()` (a pointer test, or a comparison of the triangles
    when the list was copied), `files::quads_on` puts it back on the mesh built from the file. Dynamic topology's tidy (`tidy_object`) and the export's compaction clear it.
  - *The wireframe.* `fs_wire` reads `hide`, a flat per-triangle word from `quad_flags` (group 2, binding 3 of the wire pipeline: the painted look's own bindings are 0 to 2 of that
    group, so they don't meet): bit `c` is the edge opposite corner `c`, and the edge counts as far from the line wherever it is (`max(e, skip)`). An object with no pairing is bound one
    shared word, and the shader reads a one-word list as "no quads here" (`arrayLength`), so those models and the other passes pay a length read a corner of the wireframe and
    nothing else; flags are only made while the wireframe is on (`quad_wire_upkeep`), for models of at most 600 000 triangles, and sent again only when a hash of the pairing, the
    hidden bits and the card's order (slot for slot or packed to the shown triangles) changes. A pair with a hidden half keeps its diagonal drawn (it is the rim then).
    While a new mesh or a new list of triangles is on its way to the card the flags wait for it, so a hide on a quad model may show its old diagonals for the frame the list lands.
  - *Export.* `.obj` writes each pair as one four-point face where its lower triangle stood (`retopo::fan_quads`: the points start at the diagonal, so Barro's own fanning of a
    quad reads back the same two triangles, the halves side by side), triangles that stand alone as triangles; objects joined for the other formats keep their pairs (`Scene::joined`);
    `.glb` and the baking pair keep each pair's two triangles one after the other; `.stl` and `.3mf` are triangles.
  - *Not done.* Reading a quad `.obj` back doesn't recover the pairing (its quads are fanned as before); a model's pairing is not in an undo step, so undoing and redoing the
    retopology leaves triangles; a pairing is not carried to the lower or higher level of a multires model (it belongs to the level it was made on).
- **Numbers** (release, the tests' own meshes; "quad share" is quads over quads plus loose triangles): a ball of 20k triangles to about 300 and 800 quads, 94% and 93% (97% and
  96.5% of the triangles are in quads); a cube to 600 (corners kept, all twelve edges chains of edges), 90%; a torus to 800, 92%; a ball with a band and a round patch as face
  sets, 88%, with every border point on the model's own border; 76 to 96% of the points have four neighbours in the quads (the corners and borders bring it down). A 200k
  triangle torus to 2k, 8k and 30k quads takes 0.36, 0.44 and 0.83 s (`timing_on_two_hundred_thousand_triangles`, ignored), 95 to 96% quads.
- **Guide lines** (task 162): **Follow guide lines** in the section takes the guide lines drawn with the Lines tool (see **Lines on the clay**). `Options::guides` is a list of
  polylines in space; `prepare` lays each on the working copy with `lines::snap` (a path of its edges, any stretch further than 2.5 edges from the surface left out) and adds the
  edges to the feature edges, so a guide is held to exactly as a face set's border is: the direction runs along it, the lattice has a row on it, an open end is a corner. The
  For baking dialog's quad low takes the guides of every object (placed where it stands) in `QuadLow::options`, **Loops follow guide lines**. Test:
  `a_guide_line_becomes_a_chain_of_edges_along_it` (a tilted circle on a ball gives a closed chain of new points within a fifth of an edge of it, none of the kind without it).
- **Not here yet.** Edge loops don't yet slide to
  even out along a line, and a line's nodes are spaced from its own length, so a short line between two corners may carry only its corners.

### Decimate (`decimate.rs`, `app/decimate.rs`)

Takes triangles away and keeps the shape, for printing and game engines.

- **The collapse.** Garland and Heckbert: every point holds the squared distance from the planes of its triangles (area
  weighted, ten numbers in `f64`), the cheapest edge goes first from a heap, the two points meet where the summed quadric is
  least (leaning towards the middle where it leaves them free, so a flat patch never blows up), and the edges round the new
  point are queued again. Nothing is searched for: entries carry the sum of their two points' stamps, so a changed point
  makes them stale and they are dropped as they come off. Costs are looked at again when popped and queued back if they have
  grown. A collapse is refused when the two points share more neighbours than the edge has triangles (a fold or a pinch),
  when fewer than three neighbours would be left, when two rims would be pulled together, when a triangle round it would turn
  by more than about 84 degrees, or when it would become a sliver it wasn't.
- **Sharp edges.** Edges are marked: a rim, the border between two face sets, the border of what's hidden, a fold sharper than the
  crease angle (35 degrees by default, measured against each triangle's own first normal, however the mesh changes). A marked
  edge adds a plane through it square to its triangle (weight ten triangles' worth), so a point can't leave it for free.
  A point with no marked edge is free; with exactly two, and a turn of under 60 degrees, it's on a line and only collapses
  along it, to one of its own ends; any other count is a corner and doesn't move. Two corners never meet. The marks live
  in six bits a triangle and are patched where a collapse joined two triangles. With **Keep sharp edges** off none of
  this runs (the plain quadric, for comparing); a rim still can't be pinched shut.
- **The mask.** `MaskUse::Keep` holds masked points (0.5 and over) where they are, `Only` holds the unmasked ones, so
  only the masked part thins; a held point takes anything free that meets it. The mask goes across by the point each new
  one stands for (`Carry` on a corner of an old triangle, so `remesh::carry` does it).
- **What goes across.** A collapse only takes triangles away, so every triangle that's left is an old one (`tri_from`) and
  face sets and hidden bits go across exactly, by `faceset::gather_ids` and `hide::gather_bits`, not by a majority of
  corners like a remesh's.
- **Cores.** A model of 200 thousand triangles or more is cut along the page order into a couple of regions a core, each thinned on
  its own core to twice the target with the points on the cuts held still, then put back together (a cut point is one point)
  and thinned again whole to the target with the cuts let go. The creases of the second go by the old triangles' own normals
  (`tri_from`). A region with a long cut stops early (four triangles to a point on its cuts) so the cuts are never what
  squeezes it. This took 5.2 million triangles to 10 percent from 26 s to 4 s, at about the same error.
- **Where it runs.** `app/decimate.rs` takes the model the way a remesh does, runs `decimate::decimate` on the levels pool,
  carries the layers, builds the `SculptMesh` there and hands it to `adopt_mesh`, so it undoes as one step and the card gets it
  a slice a frame. The model's levels go, and it asks first. It stops where the heap has nothing left it may collapse
  (sharp edges and the mask can hold it above the target) and says so.
- **For the exporter.** `decimate::decimate_copy(pos, tris, &Options, &Ctl)` works on slices and returns a new pair, leaving the
  scene alone.

### Extract (`extract.rs`, `app/extract.rs`)

Turns the masked part into a shell of its own: plates, capes, collars, boots.

- **What is taken.** Triangles whose three points average the **Masked from** level or more (half to start with), not blank and not
  hidden. A point where two picked patches touch only at that point is made into one point a side, so the rim is clean loops.
- **The shell.** The picked triangles are the outside; a copy turned over is the inside; each rim edge becomes a strip of side
  triangles between them, in as many rows as the thickness is edge lengths of the rim (up to 24), cut along the shorter diagonal. The
  offset follows normals averaged with their neighbours three times, so a ridge doesn't push through itself. The result is closed
  and consistently wound, which is what remesh, Loop levels and dynamic topology need.
- **Smoothing.** Rim: Taubin steps along the outline only. Shell: Taubin steps over the points inside, the outline held.
- **Sets and layers.** The outside keeps the sets it had; the inside and the rim each get one after the highest in use. Layers go
  by point, so the inside and the band take the row of the point they stand on. The mask doesn't go by default, so the new object is free
  to sculpt; **Keep the mask on the shell** takes it (each point the mask of the point it stands on, so the shell is masked where the clay was).
  Hidden triangles aren't taken (they're left out of what's picked), so there are none to carry; a shell is flat, so it has no levels.
- **Live.** The model is flattened once on a worker when the panel opens (again if the model changes under it); each build starts from
  that. The finished mesh is sent to the card a slice a frame as a parked mesh under one of two ids that take turns, and the renderer
  draws it last, tinted, blended and tested against nothing (`Renderer::preview`), so a shell pushed in under the clay shows through
  it. A slider moved mid-build doesn't stop the build; the next one starts from where the sliders are when it ends.
- **The card.** A build that lands while the last is still being sent waits its turn (`ready`; a newer one takes its place) and no build
  starts while one waits, so a drag makes no more previews than the card can take (before, every build replaced the one on its way and
  nothing showed until the drag ended). The slices go through the two upload buffers (`Renderer::pump_parked`), into buffers the two ids
  keep for the next build (`park_stream_again`: reused when big enough, else made with a fifth to spare), so a build costs the driver no
  new memory and no frame waits for memory to be given back; the meshes the window lets go of are dropped on a thread (`bury`).
- **Make it.** Takes the preview's own mesh when it's what the sliders ask for (38 to 51 ms on 5.2M), else builds on a worker, and adds
  the object as a parked slot (`add_piece`, as a split's piece is). It's **one undo step**: a marker step on the model's history
  (`History::push_marker`: it changes nothing in the model) with the shell linked to it (`splitlink.rs`), so undo takes the shell away
  and redo brings it back with its own history. The model stays the one in hand, as after Split off; the shell is a click away in Objects.
## Tube, Lathe and Trace (`curve.rs`, `rings.rs`, `tube.rs`, `lathe.rs`, `trace.rs`, `curvetool.rs`, `app/curve.rs`)

Three tools that make a new object from a curve drawn in the view. They share the curve, the editor, the preview and the commit; they
differ in where a point may go (a tube's on the clay or in the air, a lathe's in the plane of its outline, which holds the axis and is
fixed once the first point is down, a trace's in a plane square to the view through the model's middle) and in what is built from it.

- **Trace** (`trace.rs`) is for the shapes a lathe can't spin: an outline drawn round a picture on a view, always a ring, made a slab.
  The outline is sampled Detail points round, an outline that crosses itself is refused (each piece against those whose boxes overlap
  it), and the inside is filled by the cut's cap (`cap.rs`, even points and Delaunay flips). Any edge between two outline points that
  aren't neighbours is split at its middle, so every triangle has a point inside and the top and bottom share only the outline. Each
  point inside rises and drops by a quarter ellipse of its distance in from the outline (Rounding wide, half the Thickness high), flat
  beyond. Puff blends that towards a balloon (`inflate`): a membrane held at nothing on the outline and pushed up evenly (Laplacian -4,
  cotangent weights over the cap's triangles, negative ones dropped, conjugate gradients from a guess of d (2D - d)), its square root
  the height, scaled to half the Thickness at its fullest. A circle becomes a ball, and there is no ridge along the middle as a Rounding
  wider than the shape leaves (the distance in turns sharply there). A 184 point pen trace at Detail 256: 12 thousand triangles, 9.5 to
  9.9 ms on the worker with the mesh. Puff adds the solve: a circle at Detail 256 33 to 115 ms, 512 161 to 331 ms, 1024 1.08 to 1.84 s
  (`cargo test --release puff_timing -- --ignored --nocapture`). A curve tool's press
  goes through when the clay in hand is hidden, ghosted or locked (hiding it is how you see the picture behind it); only Join asks.

- **Even triangles from rings.** A surface is rings of points one after another, and the strip between two rings is zipped by angle, so a
  ring of 64 and a ring of 40 meet in triangles of the same size. A ring has as many points as its length asks for (the edge is the
  thickest ring's perimeter over the Detail or Segments setting), the rings are 0.87 of an edge apart, and a ring too small for three points
  is a pole, closed by a fan. That is what keeps the triangles even as a tube tapers, down to a point, and at the poles of a lathe, where a
  plain fan from 64 points makes slivers. A flat cap is the same rings, shrinking to a point; a dome is the rings of a quarter sphere.
- **Clumps of hair.** The **Lens** profile (a leaf: wide, thin, pointed at both edges) and the tube's **Taper** (`Params.taper`: each ring's radius times `tapered`, by how far along the
  curve's length it is, to nothing at the end, a little fuller than a cone) make one stroke one pointed clump. A lens lies on the clay it was drawn on: the editor keeps the way the clay faced
  where the first stroke went down (`Edit.lay`) and `laid_up` turns it into the tube's up, so the thin way is along the surface's normal. **Clump of hair** in the panel sets lens, full taper and Join to the model.
  A taper is ignored on a ring, which has no end.
- **A stroke on the clay follows it round** (task 155's look). A drag is thinned to points on the screen (`simplify`, 3 pixels), and a drag straight on the screen across a ball kept only its two
  ends, so the tube ran as a chord under the clay and a Clump of hair came out as a speck. `in_space` then adds back the stroke's points where, placed in space, it strays from the run between
  kept ones by more than a fifth of the radius (at most 96). Test: `a_stroke_straight_on_the_screen_across_a_ball_keeps_points_round_the_clay`.
- **In the window** (`BARRO_BENCH=8 BARRO_BENCH_CURVE=tube200,lathe64`, a 1.3 million triangle sphere in the scene): the first preview of a
  200 point tube is on screen 65 ms after it is drawn (5.3 ms of it the build on the worker), then dragging a point for 240 frames builds a
  preview a frame (3.2 ms median, worst 6.7 on the worker) and the window's own thread takes a median of 2.6 ms and a worst of 4.5 ms a
  frame; **Make it clay** takes 39 ms to the new object (worst window frame 7.9 ms). A 64 segment lathe: first preview 35 ms, a drag builds
  in 0.4 ms (worst 0.64), the window median 3.1 ms and worst 4.4 ms a frame, **Make it clay** 36 ms (worst frame 5.6 ms).
- **Numbers.** Builds without a window (`curve_timing`): a 200 point tube (50 thousand triangles at detail 24) is 0.8 ms for the surface and
  2.9 ms with the mesh the card is sent; at detail 64 (359 thousand triangles) 4.8 and 23 ms; a 64 segment lathe (4 thousand triangles) 0.08 and
  0.35 ms, at 256 segments (64 thousand) 0.8 and 3.6 ms. How even the triangles are (4 root 3 times the area over the sum of the squared edges,
  1 for equilateral): a lathe ball of 64 segments averages 0.94 with its worst 1% at 0.83 and the worst 0.54 (the poles included), a column
  0.88 / 0.84, a round tube that thickens fivefold 0.86 / 0.82, a square one 0.85 / 0.72.
- **The curve.** Centripetal Catmull-Rom through the points (it doesn't loop or overshoot when a pen's points are far apart on one side and
  close on the other), the radius and twist smooth along it, and a point marked a corner (the Lathe's) is a sample and a straight-line
  tangent. Frames are rotation-minimising (the double reflection method), so a flat or square tube doesn't spin; the twist turns the profile
  on top of that. Polygon profiles keep every corner as a point (at least their corner count), spaced by length along each side.
- **Facing out.** Everything is built so that the triangles face the way the surface runs; a closed lathe or tube then checks its volume
  and turns itself out if it came out negative, and an open lathe goes by which way the outline runs. A mirrored copy turns its triangles over.
- **Live.** The surface depends on the curve and the settings alone, never on the model, so a build is a few milliseconds and the preview
  follows a dragged point every frame. The spec (points, settings, copies) is compared with what the last build was asked, so nothing is
  rebuilt for no change; a change that comes during a build waits for it. The preview is `Renderer::preview` the way the extract's is, with
  ids of its own, and the extract panel gives way when a curve tool is picked and the other way round.
- **Editing.** A drag that starts away from the curve is the pen: starting on the clay it follows the clay, starting in the air it stays at
  the depth of the last point (Alt makes a stroke that starts on the clay stay in the air). The stroke is cut down to a few points
  (Ramer-Douglas-Peucker, 3 px) and goes on at whichever end of the curve it was drawn from. A press on a point picks it and a drag moves it
  (a point put on the clay moves on the clay); a press on the curve puts a point there and carries it off; Ctrl+click or Delete removes.
  The points, the look and the panel's choices are in the scene's one undo (see **Undo** below, one timeline): each change is a mark, a point
  dragged round or a slider held down one of them, and Ctrl+Z walks them in order with the strokes, picks and settings around them. The panel's Undo and Redo buttons are the scene's.
  A point within ten points of a mirror plane snaps onto it (the lathe's snap is to its axis, which makes a pole).
- **Make it clay** adds the surface as a new object after the one in hand, placed as it is, with its own undo, and puts the Draw brush in
  hand. The tube is made in the object's own space, so on a moved object it is drawn where the curve was. **Join to the model** (Make it
  clay and join) then hands the new object to the Boolean tool's join (`boolean_join_with` in `app/boolean.rs`), exact or with the smooth
  blend (a little over half the thickest radius wide; a lathe's is a twentieth of its reach); it leaves the Boolean panel's own choices as they
  were, and when the model has levels it asks about dropping them the way the panel does. Undo takes the join back and the tube with it.
  Undo puts the curve back in hand as it was before it was made clay (its tool, points and plane), so it can be edited and
  made again; after a join, cut or trim it is the one press. The next Undo takes the curve's last point back, and so on through its points and
  on to the work before it (task 186). Redo walks the same way forwards and makes it clay again at the end, unless the curve was changed
  after the undo (new work drops the redo, task 184).
- **Rings.** A closed tube (`Edit::closed`, `Params::closed`) samples the curve round (`curve::sample_loop`: the Catmull-Rom wraps, a corner
  at the first point counts) and has no caps. A frame carried round a loop comes back turned about the curve (more on a bent loop), so
  `curve::frames_loop` also says by how much, and each ring's profile is turned back by that share of it so the seam has no step, whatever
  the profile. It is a torus (Euler number 0), facing out.
- **Corners on tubes.** A point marked a corner is a sample (`Sample::corner`); its ring is stretched across the turn by one over the cosine
  of the half angle (never past 2.5), so the tube keeps its thickness through the bend instead of pinching on the inside.
- **Part turns.** A lathe with a **Turn** under 360 degrees makes each ring a pie slice's edge (the rim for that many degrees and the two
  straight runs in to the axis); those corners sit at the same share of the run in every ring, so the flat faces at the sides are the strips
  between rings, and the ends are capped by slices that shrink to the axis. Closed, facing out, and a whole turn is the old surface exactly.
- **Pen pressure.** Drawing a tube with a pen, each point of the stroke has the radius its pressure asks for (the pen's size curve when that
  is on, else its strength curve; never under a tenth), and the stroke keeps extra points where the pressure strays more than 0.12 from a
  straight run between the kept ones (`curvetool::with_pressure`, at most 48), so a swell survives the simplifying. A mouse draws at the Radius.
- Not done: a tube that avoids folding where it bends tighter than its own radius.

## Cutting

The **Cut** tool (**L**) trims, slices and splits the model along a lasso, a line or a box drawn in the view. The task asked for
exact cuts against triangles, holes capped, and a result that remesh, multires and dynamic topology accept.

- **The outline goes through everything.** It's taken along the way you look (a pyramid from the eye, or a prism in an orthographic
  lens) through the whole model, front and back, like Nomad's trim. A line is a half plane (a polygon that reaches twelve views out).
- **Exact, and watertight.** Every point is inside or outside the polygon. A triangle with all three on one side and no outline
  piece across it is left alone (a bin of the outline's pieces finds the ones that are across it). The rest are cut: each edge
  of the triangle is crossed by the outline in a few places, found once per mesh edge from its two points in number order, so the
  two triangles that share the edge find the very same new point to the last bit. In a triangle the outline's pieces and its
  sides are a small planar graph in the triangle's own corner coordinates; its faces are told inside from outside by walking across
  the outline's pieces from a corner whose side is known, and each face is triangulated by ear clipping (the widest narrowest angle
  first). Faces keep the parent's winding, face set and hidden bit; the mask is carried by the points (new ones lie between).
- **What keeps flat views honest.** The camera is turned by a hair (3e-5 radians) so a face seen exactly edge on has a width to cut;
  the maths is in f64; an outline wholly inside one triangle first splits that triangle in three round a point inside it; the
  outline's self-crossings are made corners (even-odd, like the mask's lasso). Triangles with a point behind the camera are left alone.
- **Caps.** (Even triangles are the default fill, which the look on the first cut picked over the flat cap.) The rings the cut leaves (boundary edges of one side whose points are both new, followed head to tail) are each laid on
  their own best-fit plane and ear-clipped, then edges are flipped until every one passes the Delaunay test (the ring's own
  edges are never flipped). A cap edge that would double an edge the surface already has between two ring points (where the cut
  narrows to a single triangle) is split at its middle, so no edge ever has four faces. Even density puts a hex lattice of points
  inside, `spread` times the model's edge length apart (the edge of the triangles that were cut, since the ring's own pieces run
  across triangles and are shorter), and relaxes them in the plane.
- **A ring that bends.** The ring's points keep their own heights off its best-fit plane, and each new point inside is let down or up
  to the mean of its neighbours' heights (conjugate gradients on the cap's own graph, a quarter of a second at the most, held between
  the ring's lowest and highest), so a saddle ring gets a saddle cap and a ring on a curved surface a dome, not a flat disc cutting
  across. A flat ring skips it. (Only an even cap has points to lower; a flat cap is just the ring's own points joined.)
- **Rings inside rings.** A ring that goes the other way round (up to a right angle off), is smaller, stands within the outer one's
  radius of its plane and has all of itself inside it, seen along the outer one's normal, is a hole of it: the two are joined by a
  bridge of two edges from the hole's right-most point to a point of the outer ring it can see, and clipped as one. A donut sliced
  flat is capped as a ring, and so is a hole on a curved surface whose ring tilts away from the outer one's plane.
- **Open surfaces.** A cloth or a bowl has edges only one triangle has. A cut chain that runs out against one isn't a ring of cut
  points, so when a chain doesn't come round (or when only what shows is cut) every half-edge of the model is sorted (`find_boundary`,
  about the cost of a remesh's edge pass, and only then), and the ring is followed along the model's own open edge too. Such a ring
  is **left open and counted**: the line that says what was cut says how many ("2 holes left open against the model's own edge")
  and **Cap open surfaces too** closes them with the same cap. A closed model never takes this path, and is cut as before.
- **Only what shows.** **Only what shows** in the Cut menu cuts the surface the camera sees (`Work::cut` with `only_seen`, through
  `Seen::over`, the depth grid the mask's box uses, made for a plain list of triangles): after the cut every piece the outline took in
  that has something in front of it is given back to the side it was on, judged at its middle against the nearest depth in the cell
  with a slope allowance. The back of the model, and anything behind a fold, is left as it was (the line the outline's prism makes
  through it is cut all the same, since a crack between a cut triangle and one not cut would be worse). The hole is bounded by cut
  points and by triangles of the model's own (where the visible part ends), so it takes the open-surface ring path; a point where the
  hole touches itself (a strip of front no wider than a triangle) is given a copy for each fan (`unpinch`), so the result stays manifold.
  Where the surface turns edge on at the silhouette the camera's answer flips triangle by triangle, so the taken set is tidied before the
  rings are made (`cutspecks::tidy`): a patch of triangles sharing edges and one answer, with no more than 4000 triangles and no more than
  2 points across on the screen, is given back (a seen patch among the unseen is left out, an unseen one among the seen is taken in), unless
  it touches what an earlier pass took (seen) or the outside of the outline (unseen). A line and a lasso over the silhouette of a 5.2M
  sphere went from 85 and 102 rings to one each, for about 60 to 160 ms more.
  A hole can touch its outer ring (or another hole) at a point of the model's own, so the point is a place of two rings: the cap used to
  have it twice, which left slivers or an edge with four faces (82k and 330k triangles, task 83a). Now the points where rings touch are
  split one to each fan of triangles before the caps (`split_pinched`) and the rings joined again from the edges, `cap::cap` draws a
  touching point a hair in (flat drawing only), a Delaunay flip never makes an edge that is already there, and a sliver folded onto one
  point is dropped. `a_cut_of_only_what_shows_is_closed_at_every_resolution` checks levels 3 to 7, eleven outlines, flat and even caps.
- **Where it runs.** `app/cut.rs` works like decimate's: a snapshot, `cutparts::run` on the levels pool, `adopt_mesh`, a pill with
  Cancel. A split takes its piece as a new object linked to the step (`splitlink.rs`). The bench is `BARRO_BENCH_CUT`.

## Booleans

**Boolean** (the menu, or **Boolean...** in the Objects panel) joins, subtracts or intersects the object in hand with a second. Two
paths, as the task asked.

- **Exact.** The second is nudged first: grown by 3e-5 and shifted a third of that (a different way each of four tries), so no face
  of one lies flat on a face of the other and no point sits on the other's surface. Growing is what keeps a cut that is flush with a
  side open (a shift alone leaves a hair-thick skin half the time). Both go on a grid of 2^26 steps across their joint box and every
  test is an `i128` determinant, so nothing is a matter of rounding. Where an edge of one goes through a triangle of the other is a
  **point**, named by the edge (its ends in number order) and the triangle, so both triangles on the edge, and every pair the point is
  in, find the same one. A crossing pair has exactly two, the ends of a segment of the **seam**. Each triangle with segments in it is
  split by `boolcdt.rs`; the pieces are joined into regions across every edge that isn't the seam, each region is asked of the winding
  number once, at its biggest piece (so a sliver is never asked), and join keeps the outsides, subtract the first's outside and the
  second's inside turned over, intersect the insides. The seam's triangles get a face set of their own; the mask goes by the point
  (a seam point takes what is between the ends of its edge), face sets and hidden bits by the triangle a piece came from, the second's
  face sets numbered after the first's. The result is checked closed (when both were) and made again nudged another way if it isn't.
- **Smooth blend.** The remesh's grid and surface nets with two distance fields: `smin(a, b, k)` for join, `smax(a, -b, k)` for
  subtract, `smax(a, b, k)` for intersect, `k` the radius. A point the other's distance can't be found for within the width gets its sign
  from the winding number (once a block when the block holds none of its triangles). Points are drawn back to the old surface only outside the blend's width, so the fillet isn't flattened.
  The narrow band is made as the remesh makes it, with no wide reach for the triangles. The blocks within a quarter of the width of one
  surface and the width and a quarter of the other (the surface of the blend is within a quarter of the width of one of the two, and the
  other is within the width of that) are asked point by point of a tree of boxes (`bvh.rs`): first for what is near either, and a point
  with neither near is left, then for the other within the width of the nearer. So the work follows the length of the seam and the square
  of the width, not a triangle list's reach (two 1.3M balls, 16 voxels wide: 53 s before, 1.7 s now; 8 voxels 11.6 s before, 1 s now; 32
  voxels 5.2 s). The width is held to 32 voxels (`MAX_BLEND`) and the points to a hundred million.
  A point is in the fillet when both distances are known and within the width of each other (for subtract, of each other's opposite);
  the triangles whose three points are all in it get a face set of their own, as the exact seam does.
  The radius is drawn live: the seam (the exact path's first half, on a worker, redone when anything it depends on changes) as a
  line with a band as wide as the radius round it.
- **The second object** is used up (unless **Keep the second object**): it leaves the list with the step, and undo brings it back with
  its own history (`splitlink.rs`, the other way round from a split's piece). The levels of the first are dropped, after asking.
- **Not yet.** A seam through a triangle with no area is refused after four tries (it says so); open meshes are joined, not closed.


## Pictures (`picture.rs`, `renderer/piece.rs`, `raytrace.rs`, `tracer.rs`, `app/picture.rs`, `app/trace.rs`)

**File > Save a picture...** writes a PNG of the view as it stands (look, lens, angle): 1x to 4x the window, a preset (Full HD, 4K, 6K, 8K)
or a size of your own up to 8192 a side, on the view's background or on nothing (the PNG has alpha, and the model's edges fade into it
properly). It is drawn offscreen into targets of its own, so the window never changes size: a tile of at most 2048 a side at a time, the
view's projection narrowed to the tile, each tile drawn as passes over 800k triangles loaded onto the last. The creases the view darkens
(`look.z` in the shader) are scaled by the picture's size against the window's so they come out as strong as they show on screen. Only
the few frames it takes hold the brushes still.

**File > Save a turntable...** turns the camera once round the up axis in 24 to 360 frames (default 120 at 30 a second), each drawn as a
picture and handed to a worker that pipes raw frames to ffmpeg (an H.264 MP4) if it is on the path, or writes numbered PNGs in a folder
named after the movie if it isn't. Progress and Cancel sit bottom left; Cancel takes a partial file away.

**Ray-traced** (a choice in the picture dialog, never in the sculpting loop): a progressive path tracer in a compute shader over a BVH
of the visible objects. The model's points go off a slice a frame; one worker builds the tree (a median split, leaves of up to four
triangles, node count known up front so subtrees build in parallel: 5.2M triangles in about 0.3 s), sends it over, and traces a sample a
pixel at a time in slices of a few milliseconds, two submissions in the queue (waiting on each alone cost a turn of the card's time slice
when others share it, and a pass crawled). The light is the studio's key as a soft box, sampled directly (so its shadows are soft), and a
sky found by rays that leave the model (so tucked-in clay is occluded); the clay is the look's colour and gloss, and where the mesh has
layers named `colour` (3), `roughness` and `metal` they are used instead, point by point, and where the model came painted (see **Painted models**) its maps are read at each hit. Fireflies are held to a bright
sample's worth; there is no denoise, the samples average out. A popover shows the sums so far (a small picture the card writes on its
own), with **Stop and save** (finish the pass in hand and save) and **Cancel**. Bigger than the card's buffer it traces a band of rows
at a time. wgpu's ray queries (`EXPERIMENTAL_RAY_QUERY`, wgpu 30) were considered and left: they are experimental, have to be asked for when
the device is made (for every user, on every start), and need bottom-level structures built for 5.2M triangles each time, where the
compute BVH is the same on every card Barro runs on. Not in it yet: face-set tints and masks (the raster picture has them), ghosts.

## Painted models (`skin.rs`, `studio.rs`, `renderer/painted.rs`, `app/skinwork.rs`)

Barro doesn't paint (that stays in Umber); it shows what Umber painted, as painted. **Open** or **Import** a `.glb` or `.gltf` whose materials have pictures
(what Umber's export writes: base colour, a roughness-and-metal picture that is also the occlusion one, and a tangent-space normal map; the first set of UVs;
one primitive for each material) and the model keeps them: the **Painted** look (View > Look, and on by itself when such a model opens) draws the maps
under the studio light, and the ray-traced picture reads them at every hit. Not read: emissive, clear coat and the other `KHR_materials_*`, texture
transforms, a second set of UVs, alpha cut-outs.

- **What is kept** (`skin.rs`): `SculptMesh::skin`, an `Arc<Skin>`: the pictures decoded and laid out one layer to a material, at the biggest map's side (up to
  4096), every mip down to one pixel; the UVs as three pairs a triangle (a seam is one point with two UVs, so a UV belongs to a corner, not a point), in the
  mesh's triangle order, which the open keeps through the weld (`weld::clean_tracked`) and the page sort (`SculptMesh::new_tracked`); a material byte a
  triangle when there are several. It holds the `tris` list it was made for and counts only while the mesh still has that same `Arc` (`SculptMesh::skin()`):
  a stroke only moves points so it stays, and a remesh, decimate, dynamic topology (even padding the last page), a cut or a level step makes new triangles and
  leaves it nothing to lay on (unless the step lays one: `skincarry.rs`, `rebake.rs`). The source pictures stay as they came (`Source`), so a save writes them back as they were.
- **In a project** (`io/barro.rs`, version 12): `skin` (JSON materials), `suvs`, `smat`, and a `simg` for each picture, after the object's other chunks.
- **Asking first** (`app/skinwork.rs`): Remesh and Decimate ask **Keep the painting** (re-bake it onto the new triangles), **Drop the painting** or Cancel; turning
  on Dynamic topology can only drop it (its triangles change under every stroke), and does so as a step of its own. A cut keeps the painting without asking (on the
  part left and on the piece), and so does a level step (below). **Split off** (a face set cut off as an object) asks the same question, and so does **Split to fit** (task 119; below); anything else that makes new
  triangles and doesn't carry the painting drops it and the status line says so.
- **Undo brings the painting back** (`history::MeshData::skin`): every whole-mesh step carries the skin it began with, so one undo gives back the clay and the
  painting exactly, and a redo and another undo again. The maps are shared by `Arc` (never copied; `Skin::on` lays the same skin on the copy of the triangles undo builds,
  keeping its id so the card keeps what it holds). Tests in `src/skinundo_tests.rs` (and one in `cut.rs`): remesh, decimate, cut, level step, dynamic topology and its stroke.
- **Re-bake** (`rebake.rs`, on the same worker as the step): new UVs by normal clustering (charts grown across shared edges while the triangles stay within about 45
  degrees of the chart's direction, flattened along it, shelf-packed into one square at one texel size), every texel claimed by a triangle (the gutter of a few texels
  too), then each texel finds the nearest point of the old surface (`bvh.rs`), reads the old maps there at the matching mip level and writes the new ones; a tangent space
  normal goes through the world, out of the old triangle's frame and into the new one's. The result is one material at the old side (512 to 4096), whatever the old one had
  (each texel takes its material from the old triangle it landed on). Bench (`BARRO_BENCH_REBAKE=1 BARRO_BENCH_REMESH=0.004`, a 1.3 million triangle painted sphere remeshed to 2.36 million):
  worker 681 ms without the painting, 1286 ms with it (the re-bake is the other 600 ms), the window's worst frame meanwhile 10.1 ms against 3.9.
- **Carry** (`skincarry.rs`, task 116): a step that keeps the surface and only cuts its triangles up or joins them again bakes nothing. A **level step** (`app/levels.rs`,
  `paint_level`) takes the new triangles' UVs from the old ones: a subdivision cuts each triangle into four by the middles of its edges (`made` says which child is which),
  and a UV is flat, so a corner on an edge's middle has the middle of the two UVs; a step down reads the corners of the children that sit on a triangle's corners, and checks
  that cutting those up again gives the UVs it began with (to a quarter of a texel), else it bakes (`rebake.rs`) as it also does when empty slots were closed up first. The maps are
  shared (`Skin::relaid`), nothing asks, and it costs nothing a person can see: a 1.3 million triangle painted sphere subdivided to 5.2 million, worker 342 to 359 ms and the
  window's worst frame 1.0 ms, the same as the unpainted sphere's 354 ms and 1.2 ms in the same session; forced through the re-bake (`BARRO_LEVELS_REBAKE=1`) the same
  step takes 1253 ms (a step down 1545, up 1717) with the worst frame 15 to 16 ms. **Split off** (a face set cut off as an object, `app/sets.rs`) asks Keep, Drop or Cancel
  and each part carries the UVs of the old triangles it has (`part`, `keep_part`): a part that lies on more than about an eighth of the old map shares the whole map, a smaller
  one is baked onto a map of its own at the smaller power of two it needs, so a piece doesn't hold the whole model's maps. One undo step either way (`adopt_mesh`).
  **Split to fit** (`app/printsplit.rs`, task 119) asks the same question (`Pending::SplitFit`). Its cuts, connectors and numbers make triangles no old one is the same as, so
  every part (the object in hand and each "part N" object; not the dowels) is baked from the old painting (`skincarry::bake_piece`, `fix_start_painted` in `printfix.rs`) onto a map of the
  side its surface needs (`Rebaker::side_for`: the part's area at the old texel density, with room for packing, a power of two, never over the old side, 512 at the least).
  **Extract as a shell** (`extract.rs`, `app/extract.rs`) needs no question (the model isn't touched): the shell says which old corner each of its corners stands on (`Shell::corner`: the outside
  is the old triangles, the inside the same turned over, the band takes the UVs of the rim edge it hangs from), so it shares the maps, or is baked onto a smaller map of its own when it lies on
  less than about half of them (`skincarry::keep_shell`). Make it builds the shell again with its painting (the preview stays plain clay); one undo takes the shell away.
  Task 116 also folded Send to Umber's own simple unwrap into `rebake::unwrap` (stretch at the 99th percentile 1.5 against 2.6, 27 ms against 63 ms on 327 thousand
  triangles; the re-bake's maps used to come out mirrored and now read the right way round).
- **On the card** (`renderer/painted.rs`, `vs_paint` and `fs_paint`): the maps go over a slice a frame (2 MB and 2 ms at most) and the model is clay until
  they are all there. The painted look reads the clay's own vertex buffer (so a stroke shows) through the wireframe's route: a list of the skin's triangles,
  a UV for each corner, the material bytes and the hidden bits, one draw of 3 vertices a triangle. The tangent frame comes from the screen derivatives of the UVs.
- **One studio** (`studio.rs`): the soft box (about 23 degrees wide, up and left of the camera) and the sky (brighter overhead, warmer below) are Rust constants that
  reach both shaders as WGSL constants, so a picture saved as the view draws it and a ray-traced one are lit alike; the traced one adds shadows and bounces and
  leaves the occlusion map out (it finds its own). The painted look has no shadows.
- **Limits**: 8 materials (layers) a model, and 8 over all the objects in a ray-traced picture, which holds the maps at up to 256 MB in all.
- **Send to Umber** (task 109, `umber.rs`, `app/umber.rs`): **File > Send to Umber...** writes the object in hand to `<config folder>/umber/<name>/sent/<name>.glb`
  with UVs and opens it in Umber (`umber --send <file> --open`; an Umber Barro starts is told `UMBER_EXPORT_DIR=<folder>/painted`). The dialog asks for the whole
  sculpt or a lighter copy to paint on (`decimate_copy`, default over 150k triangles), and unwraps a model that has no UVs (`rebake::unwrap`, the same unwrap a re-bake makes: charts grown to within about 45
  degrees of their direction, looked at straight on, turned to the tightest box, one scale for all, shelf-packed; task 116 kept it and dropped a second, simpler one); a painted model goes with its own UVs and maps
  (laid over the copy by `transfer.rs`). Umber is found from `UMBER_EXECUTABLE`, the program chosen in the dialog (`umber.json`), its desktop entry, or the path.
  **Morph targets (task 164).** With **Send its sculpt layers as blend shapes** ticked (off to start: without it the model goes as it shows, which is what Umber painted before), a send of the whole sculpt writes its sculpt layers as morph targets, as the export does (`morph_targets` on the worker, so no frame cost: the window
  only copies the layers' numbers). Umber's loader (`mesh.rs` `gltf_mesh`) reads `POSITION`, normals, UVs and colour and ignores `targets` and `weights`; its export (`gltf_keep.rs`
  `patch`) keeps the file's morph targets through, makes sparse ones whole and copies them with a vertex its unwrap splits, so the game model Umber exports has them. Nothing there chokes
  on them. The cost is that the file's points are the clay under the layers (what a morph target must sit on), so that is what Umber paints, and a layer that is on shows in the sculpt
  and not in Umber; the painting is laid back by where each triangle sits, so it still lands. A **lighter copy** is the model as it shows and has no targets, as the thinned export has
  none (the dialog says which applies). Test: `app::umber::tests::the_sculpt_layers_go_to_umber_as_morph_targets_on_the_clay_under_them` (names, deltas per written point with and
  without an unwrap's seams, the clay as the points, none on a copy or with no layers, the file read back as the same layers).
  While a hand-off is on, the folder is looked at once a second for a glTF with maps newer than the send that has stopped changing; the line at the bottom
  offers it (**Bring it back**, or **File > Bring back from Umber...**, which also picks a file). Bringing back reads Umber's glTF (`glb::read`), lays its UVs
  and materials over the sculpt's own triangles by where each sits (`transfer::lay_over`, against the surface as it was sent while the triangles are still
  those), builds the skin on a worker and puts it on as one undo step (`push_topology`). It refuses a file whose box isn't the sculpt's. **Export > glTF**
  of a painted model writes the maps, UVs and materials (`io/painted.rs`; not when thinned or joined into one object, and face sets give way to the painting).
  `docs/UMBER.md` says what Umber could change to make this smoother.
- **Not built**: re-baking after a level step or a split.

## Sculpt layers as blend shapes (`io/morph.rs`, task 157)

An expression made as a sculpt layer (smile, blink, brow up) leaves in a `.glb` as a glTF morph target, so Blender (shape keys), Umber and game engines get blend shapes.

- **What goes out.** A layer holds each point's offset in the point's own frame; a target holds the move in the world at weight 1. `morph::Source` (from a mesh, or from a scene's `sl.*`
  per-point layers, so it runs on the export worker) carries every layer to the world through the frames of the base (`multires::frame`, `sculptlayers::to_world`, a point a core),
  the same carrying the card does for a strength slider. **`POSITION` is the base, the clay under every layer**, not what is on screen: weight 0 is the neutral clay, weight 1 the layer as
  sculpted (a layer at 150 per cent is 1.5), and the layers add, as morph targets do. `mesh.weights` is all 0 (one line to change if the strengths shown should be the defaults) and
  `mesh.extras.targetNames` the layers' names (made unique and never empty, "Smile 2"). The points are the file's own, so a lower multires level exports the layers as carried down to it
  (`multilayers.rs`: a kept point keeps its offset), through that level's own frames.
- **How a target is written.** `morph::encode` writes a float `VEC3` `POSITION` accessor with `min` and `max` set (the box of the deltas, with the zero of the points it leaves still when it
  doesn't reach them all). A layer reaching under half the points is a sparse accessor (4 bytes of index and 12 of delta a point it moves); an empty layer is a sparse accessor of one zero,
  because a reader refuses an accessor with no data. No `NORMAL` deltas: engines blend the base normals, Blender ignores them, and they would double the file.
- **Where.** All four glTF writers: `glb::write` (the generic export, several objects joined by `morph::joined`), `print::write_glb` (the Export dialog's: per object, in the file's unit and way
  up, shared by a mesh's face-set primitives, merged by name when objects are merged; **thinning leaves them out**, the new points having no layers), `painted::write` (a seam's copies of a point
  all take its delta) and `glbskin::write` (the rigged export, beside the skin: `rigit.rs` takes the layers off the points at rest, which are shown, to get the clay) and Send to Umber (task 164: see below).
- **What comes in.** `glb::parse_painted` reads the targets (sparse and empty ones too) by `targetNames` (mesh or primitive extras, else "Morph 1"), the mesh's or node's `weights` as the
  strengths, through each node's transform, joined by name across primitives; at most 64 (`MAX_LAYERS`, raised from 16 so a 52-shape ARKit face comes in whole; each layer is 12 bytes a point) and the rest are counted. They go through the weld like `COLOR_0` (the file's triangles
  kept to follow the corners), then `morph::open` puts each delta in the point's frame and makes the scene's `sl.*` layers, with the model shown at the weights. Points at one place are joined by the weld, so a
  target that tears a seam apart closes it. Notes on landing say how many came in and how many were left out.
- Tests (GPU free, in `io/morph.rs` and `multilayers.rs`): exact deltas and names out and back as layers, two layers, no layers writes no targets, a lower level's targets are the layer carried down, a file from
  outside (dense, sparse, empty, welded, weighted), unnamed and too many, the Export dialog's file (unit, z up, face sets, merged, thinned), the painted and rigged writers, several objects joined.

## Game export pair (`baking.rs`, `io/baking.rs`, `app/bakeexport.rs`; task 153)

**File > Export > For baking (low and high)...** writes `name_low.glb` and `name_high.glb` for Umber's high-to-low bake, which matches the two by part name.
The low has a node for each part called `<part>` with points, normals, UVs and the paint (`COLOR_0`); the high has `<part>_high`, with points, normals and the paint.
Everything is in metres and y up (a glTF's own), and each object stands where it is placed.

- **Size (task 170).** One scene unit is what the scene's unit says (`print.unit`, millimetres by default; the ordinary glTF export does the same, `Format::Gltf` writes `Unit::M`), so a model modelled 3 across in a
  default scene is 3 mm and comes out as a speck in an engine. `baking::Size` chooses otherwise: `Scene` (the default, matching the view's readout and the glTF export, so a starter figure at its real size is right),
  `Unit(u)` (every 1 is a mm, cm, m or inch whatever the scene says) or `Height(m)` (scaled so the model is that tall, lowest to highest point of the highs, measured before exploding). The scale is applied to both files' points at
  once in `build`, so the pair still match. A model under 2 cm or over 200 m tall in the files puts a note first in `Built::notes` (the toast and the log) naming the unit it was read as. The dialog has **One unit of the model is** and the
  height it comes to; a recipe's `bake` has `unit` and `height`.
- **The budget (task 175).** A thinned low's `Target::Tris` is for all the objects. `baking::share_budget` gives each object a share by its high's triangle count, then holds any object the share would put under its floor
  (`min_tris`, 200 by default, times the parts it will be split into when face sets are parts, and never more than its high has) at the floor, holds any over its high at its high, and shares what is left among
  the rest again until it settles (water-filling; whole numbers by largest remainder), so the total stays what was asked unless the floors cost more (a note says so). `Options::budgets` names objects (any case) that get exactly a
  count, taken out first; for a quad retopology the same list is quads (`QuadLow::budgets`, through `LowMaker::make_named`). Face sets inside one object are still thinned together by the decimator (it keeps the borders
  between them): the floor for an object with face sets is a floor times its sets, not a guarantee for each. The dialog has **No part under** and **A count for one object**. A pupil of 320 triangles beside a head of 5120 asked 400 in all
  came out 24 and now comes out 150 with a floor of 150 (the head 250).

- **Parts.** An object, or each face set of an object (`Arm_set2`, with what is in no set as `Arm_rest`). Names are made safe for Umber's matcher (`highpoly::match_name`: it
  drops a trailing `.001` and a `_low`, `_high`, `-lp`, ` hp`... ending), so a `.` becomes `_`, a name that ends like a marker gets `_part`, and no two names are alike in any case.
- **The high** is the sculpt as it is, or the top level of its levels (an object standing lower is stepped up on the worker with `multires::raise`).
- **The low** is a level of the levels (the same level for every object; an object with none below the high is thinned to a quarter and the toast says so), the high thinned
  (`decimate.rs`, face set borders held, folds held only past 70 degrees so sculpted detail doesn't stop it short of the target, `Target::Tris` shared out by each high's size),
  or a **`LowMaker`**: the hook the quad retopology plugs into (`retopo::QuadLow`, **a quad retopology** in the dialog, with a count for each object). A maker gets one object's high (`Piece`: points, triangles, face sets, paint) and gives back a triangle mesh
  (split a quad mesh first); a low with no face sets takes each triangle's from the nearest triangle of the high (`sets_from_nearest`), and one with no paint takes it from the
  nearest place on the high (`colour::carry_nearest`). The dialog's low choice builds `LowFrom::Made(Arc::new(..))`.
- **UV islands (task 169).** By default (`Options::islands`, 10; the dialog's **About N UV islands**; `"islands": 10` in a recipe's `bake`; 0 for the planar charts below) the low's UVs are a
  handful of big islands made by `uvislands.rs`, not the planar charts: a smooth creature of merged spheres thinned to 3000 triangles came out of the planar unwrap in 26 charts at 32% of the map (a lumpy one in 117 at 38%, a
  grainy remesh in 4552 at 27%), and now comes out in 10 at 71% (lumpy 10 at 61%, a doughnut 10 at 66%, the grainy one 53 at 56%), with the worst texel at most 2 times too coarse or fine. The method, in `uvislands.rs`'s header: the surface is split by the
  seams that must stay (face set borders, seam lines) into regions; each region is cut into its share of the islands (by area, at least one a region) by a variational clustering (farthest-point seeds, then rounds of moving
  triangles to the neighbouring chart that fits better, with a Potts price on the border) whose border costs less in a concave crease or along a sharp fold (judged on normals smoothed over a few rings, so the clay's lumps are not
  creases) and more on the front (+Z), and whose distances are shorter across the front, so the front is one island and the seams meet round the back and underside (15 to 25% of a creature's seam length faces the front, against 37%
  of its edges); each chart is laid flat by least squares conformal maps (conjugate gradients, from a planar start) and kept only if it is a disk, its rim does not cross itself, no triangle folds, and no triangle is more than
  `STRETCH` (2) too coarse or fine (judged on points smoothed along their normals, so the grain is not counted); one that is not is cut in two and tried again, then the small ones are merged into the neighbour they share most
  with while the merge still lies flat, down towards the count asked; finally each chart is turned to 16 angles, drawn as a bitmap of cells with room (4 texels) for the gutter, and set down in the lowest place it fits
  (a free-run grid, so a fit is a few lookups), the charts in four orders, at the biggest one scale at which they all fit. The packing is the weak part: round islands leave gaps, so the map use is 60 to 70%, not 80 (a bigger map and more islands pack a little better: 70% at 4096 with 10 to 60 islands).
- **UVs (islands 0)** are `rebake::unwrap`'s charts grown to respect seams (`rebake::unwrap_seamed`, `Seams`): a chart never crosses the border between two face sets (when the sets are one part
  it still cuts there, **Cut the UVs along face set borders**) nor an edge named in `Seams::edges` (a list of point pairs). The edges are the **seam lines** drawn with the Lines tool (see **Lines on the clay**): each object's
  seam lines are polylines in space (placed where the object stands), laid on each of its parts' lows with `lines::snap` (a path of the low's edges; a stretch more than 2.5 of the
  low's edges from it is left out), and the unwrap does not join two triangles across one. **Cut along seam lines** in the dialog, on when the scene has any. All the parts' charts are packed into one square at one texel size, with a gap round each, for maps of 512 to 4096 a side. The unwrap now
  also checks each chart for crossing itself (the fan of triangles round a rough point can turn more than a full turn flat while every triangle faces the same way) with a grid
  and a separating-axis test on its flat triangles, and grows a chart that does again at tighter angle limits (`REGROW`), in the end triangle by triangle. That check runs for
  Send to Umber and the re-bake too.
- **Exploded**: each part (its low and high by the same amount) is moved away from the middle of the model until its box, with a tenth of its own size round it, clears every box
  placed before it, the biggest first; parts at the middle go out along spread-out directions. Off, the names do the matching.
- **Not done**: a model with sculpt layers steps its levels from the surface as shown, not from the clay
  under the layers; the high's normals are split at hard edges (task 164, below) but the low's are smooth.
- **Hard edges in the high (task 164).** The high's normals are split past 70 degrees (`baking::CREASE`, the angle the low's decimate holds: the export has no setting of its own): `io::baking::split_normals`
  puts the faces that meet at a point and share an edge there in one smoothing group when the fold between them is no sharper than the angle (and what a smooth way round joins is one group), and
  `write_with` writes the point once for each group, the same place and the same `COLOR_0`, with the group's normal (area-weighted over its faces). A cube's corner is three points holding the three face
  normals, a ball is unchanged, and no position moves, so Umber's bake projection sees the same surface: it welds the high's corners by place (`highpoly::triangle_ids`) and reads the normal it
  interpolates, so the split is just a harder normal at an edge. The **low is left smooth**: Umber bakes in the low's tangent space and casts along its averaged normals
  (`Rays::averaged`), a low that is smooth over its hard edges is what a normal map is made for, and splitting it would cost points and need hard edges in the game too. One sequential pass over the points, working in
  a few words a corner; tests in `io/baking.rs`.
- Tests (`baking_tests.rs`, no card): names pair up under Umber's own rule, UVs inside the square with no two triangles overlapping, equal texel size across parts, seams on face set borders
  (and not with the option off), chosen edges cut, high and low the same surface (boxes, area, nearest distances both ways), paint on both, face sets as parts, a level as the low and the
  top as the high, a retopology stand-in through `LowMaker`, exploding, hidden triangles, placed and mirrored objects, a spiral that winds twice cut where it would cross itself, and the
  files read back through `glb::parse_painted`. Seam lines: `a_seam_line_cuts_the_charts_of_the_low` (every seam edge of the decimated low has no chart across it, none holds clay from both sides of the
  circle, and with the option off the same edges are mostly joined) and `seam_lines_are_left_to_the_object_they_were_drawn_on`. `cargo test --release timing_the_unwrap -- --ignored --nocapture` times the unwrap and the whole job: on 1.3 million triangles the unwrap
  takes 0.25 to 0.9 s (16 charts), on 5.2 million 1.8 to 2.7 s, and the whole pair from a 1.3 million triangle high to a 10 000 triangle low takes 1.2 to 3.2 s (the machine was shared).

## Lines on the clay (`lines.rs`, `app/lines.rs`; tasks 162 and 163)

A way to draw a path on the model and hand it to something that wants one: **guide lines** for the quad retopology (an edge loop runs along them, round a mouth or an eye) and **seam lines**
for the bake export (the UVs are cut along them).

- **One kind of line, a purpose flag.** A line is a chain of the model's points each joined to the next by an edge (`lines::Line`: `purpose`, `pts`, `at`). Guides and seams are drawn the same way,
  snapped the same way, kept, undone and saved the same way, and a line can be wanted as either; two types would have had two tools, two chunks and two undo paths for a colour. The Lines tool has
  **Guide lines** and **Seam lines** in its bar to say what the next line is for; guides are drawn teal and seams orange.
- **Drawing** (tool **Lines**, in the Curves group of the brush panel, no key; the bar has the purpose, the counts, **Finish**, **Take the last away**, **Clear guides**, **Clear seams** and **Show**).
  Drag on the model: the points the pointer passes over (`pick` is the corner of the hit triangle nearest the hit) are joined by the shortest paths along the edges (`lines::trace`, A* in `edge_path`,
  checked against a plain Dijkstra), spurs and loops taken out (`straighten`). Or click points and press Enter (a click on the last point, or **Finish**, also ends it; Escape drops it), each joined
  to the last by the shortest path. A line that ends on, or one edge from, where it began is a loop. Alt+click on a line takes it away. Each of these is **one undo step** (`History::push_lines`, a
  `Delta::lines` that swaps the model's lines with the step's, so undo and redo are the same object) and undoes with a stroke's own undo left alone. A model keeps up to 512 lines. Locked or hidden
  objects can't be drawn on (as with the brushes).
- **Kept on the model** (`SculptMesh::lines`, shared), by point number plus where each point stood (`at`). Sculpting moves the points and the line follows them. What breaks it is rebuilt: dynamic
  topology that splits one of its edges (the line is snapped again once the stroke is over, `lines::mended`, from where its points are), and a step that builds the model again (a remesh, decimate,
  retopology, a level, a boolean, and their undo: `install_mesh` carries the lines over and `lines::resnap` lays each along the nearest points of the new mesh by the shortest edge path). A line is
  cut where the new surface is more than 2.5 of its edges away and dropped if nothing is left, and the status line says how many were dropped. A new or opened model starts with none.
- **In the project**: a `lins` chunk in each object's chunks (JSON, a small-letter tag, so an older Barro skips it and the file keeps the version its mesh needs); lines that don't fit the points are left out
  on reading. See `io/barro.rs`.
- **Used by position**, not by number: the retopology and the export work on copies with their own numbering (a working copy, a decimated low, the top level of the levels), so they are given each
  line as a polyline in space and snap it to their own mesh (`lines::snap` over a `lines::Plain` graph or the window's own mesh, which are both `lines::Net`).
- **Overlay**: drawn over the view whenever there are lines (or one is under way) and **Show** is on, or the tool is in hand. A stretch whose points face away from the camera isn't drawn (an approximation
  of hiding it behind the model: a hollow can show a line through its wall). With no lines it returns on the first test; with them it projects their points (a few hundred) and checks each edge once a
  frame while no stroke is under way. Only the object in hand's lines are drawn.
- **Not here yet**: the lines of a parked object aren't drawn until it is in hand (they are still used by the retopology's dialog choice and the export); a mirrored copy of a line (symmetry) isn't made; a
  line can't be extended or its points dragged, only taken away and drawn again; no guide for Decimate or Remesh to follow.
- Tests: `lines.rs` (the edge path between two points is joined and the shortest, checked against Dijkstra; no path between pieces; spurs taken out; a polyline in space snaps to a connected path within
  an edge of it; a stretch in the air ends a path; lines follow moved points and snap again on a finer mesh; JSON; the undo swap; nearest by pages), `retopo.rs` and `baking_tests.rs` (above), `topo.rs`
  (a line over edges that dynamic topology splits is mended), `history.rs` (draw, draw, clear, then undo and redo all the way, and a stroke's undo leaves the lines) and `io/barro.rs` (lines of two objects
  round-trip, no chunk when none, no new version, bad lines dropped).

## Recipes (`recipe.rs`, `app/recipe_play.rs`; task 167)

`BARRO_RECIPE=<file>` (or `--recipe <file>`) plays a file of steps and exits, so an agent can sculpt a model end to end with no hands. The format is in `docs/RECIPES.md`;
`scripts/recipes/example.json` makes a small creature and `scripts/captures/recipe.sh` plays it on the hidden display.

- **One path for everything.** The player is the bench's pattern (`bench.rs`): a driver in `BarroApp`'s frame loop (`recipe_step`, after `bench_step`) queues a frame's input (egui events,
  pen readings) that `raw_input_hook` hands to the window next frame, and calls the methods the menus call: `prim_recipe` (the Add menu's `prim_spawn`, with a recipe's numbers and placement),
  `merge_picked`, `remesh_start`, `lids_start`, the Tube tool and `curve_make`, `start_save`, `start_bake`. A stroke is the pointer pressing, going along the path a frame at a time and letting go
  (pen readings paired one to one with the moves, as the bench's fast zigzags are), so it is the real stroke, undo step, symmetry and GPU brush included.
- **Waiting.** A step starts when nothing is under way (`recipe_idle`: no stroke, no worker of any kind, nothing streaming to the card) for three frames, and is done when what it started
  has finished and the window has been quiet for three more. A worker's failure is the "That didn't work" question the window would show; the player takes that text as the step's failure.
- **Read before it runs.** `recipe.rs` reads the whole file in `main`, before a window opens: JSON with `//` comments and trailing commas allowed (serde_json is the one data crate Barro already
  has), each step checked with its number and kind in the message, names of objects followed through the steps (a merge takes the others away), so a mistake in step 12 stops the run at once
  with exit 2. A step that fails while playing prints its number, kind and why and exits 1; one line is printed for each step done.
- **Same on any machine.** A run points `BARRO_CONFIG_DIR` and `BARRO_RECOVERY_DIR` at a scratch folder (removed at the end), uses the bench's defaults for keys, layout, pen and brush settings
  (`quiet` in `BarroApp::new`), and leaves the updater and Blender's bridge off. Files stay on, since the player saves and exports through them.
- **Kept out of the window.** The Paint brush is reached by `paint` steps (and `stroke` with `"tool": "paint"`), as before; nothing about it is in the brush panel.
- Tests: `recipe.rs` (a good recipe; each kind of bad step with its message: top level, unknown step, missing and unknown fields, wrong values, objects not there by then, merges, strokes, paint and
  face sets, camera, lids, fur, save and bake; comments and trailing commas; the path laid out a frame apiece; the shipped example reads) and `recipe_play.rs` (the frames of a stroke: rest, press,
  moves, release, a reading for each move). The playing itself needs a window and the card: run the example under `scripts/capture.sh` (see `docs/RECIPES.md`).

## Auto-smooth (`smooth.rs`, `app/smoothwork.rs`)

A point's normal is the average of the faces round it, which across a crease points halfway between the sides: a welded cube looks like a pillow, a
printed digit's walls bloom, a coupon's edges glow. **View > Smooth angle** (Off to begin with since the rough-strokes fix, 40 degrees for a printed part, Off at 180, kept in `shading.json`, `BARRO_SMOOTH=<degrees>`
for the captures) keeps a crease sharp where faces meet at more than that. Two halves, so a frame pays almost nothing:

- **At the points, when they are sent** (`SculptMesh::shading_normal`, used by the card's page upload and the ray tracer's scene read; `SculptMesh::nrm` is untouched, so
  the brushes work from what they always did). A point whose faces all lie within half the angle of their average is as it was. Otherwise its faces are grouped across
  edges that pass the angle and it keeps the normal of one group, the one with a curve in it (the side of a round digit), then the biggest.
- **At the pixels** (`autosmooth` in `clay.wgsl`, the same in `trace.wgsl`; the angle is `g.look.w` and the tracer's `crease.x`): where a triangle's own face and the normal its points
  gave it part by more than 0.08 of the angle, the face takes over, fully at 0.2 of it (it started at a quarter, which left a faint ridge a triangle in from every edge of a remeshed cube: task 165).

It reads the same in the clay looks, the Painted look and the ray-traced picture. Changing the slider makes every model's normals again (the one in hand by the usual dirty
points, the parked ones by being sent again).

## Research

`docs/SCULPTING_RESEARCH.md` surveys ZBrush, Nomad, Blender, 3DCoat and the SDF tools: what
artists love, what they hate, and where Barro can do better. `docs/RESEARCH-REVIEW.md` checks it
against the code and sets the order. The board holds every task from both, tagged `phase-1` to
`phase-4`; the board is the plan, this file the outline.

## Milestone 1: the sculpting loop

Start a ball, sculpt it with a pen, add detail, save, open again, export to Blender.

- Brushes: Draw, Clay (builds to a height and stops), Clay buildup (square soft tip), Inflate, Smooth, Flatten,
  Pinch, Scrape (optional locked plane), Polish (edge-keeping, volume-keeping), Dam standard, Crease, Seam, Grab, Mask (done, first pass; Scrape is R, Polish is P); Snake hook, Elastic grab, falloff curves and tips (done, see **Snake hook, Elastic grab, falloff and tips**); Move.
- Pressure for size and strength, a stabiliser, sub-frame pen samples, tilt (done: per brush curves are not).
- Trim, for Flatten and Scrape (done): a switch in the brush's bar (`BARRO_TRIM=1` opens with it on, a recipe stroke takes `"trim": true`) that holds the plane from the stroke's first contact, as Lock plane does, and takes the clay standing above it down onto it, never past. The middle of the tip lands on the plane in one dab, the rim blends with the falloff, and clay below the plane is left alone (Alt on Scrape: fills up to it, never past), so one pass leaves a crisp flat facet whose edge is where the plane leaves the clay, and a second pass along the same path changes next to nothing. Hard-edged planes on soft forms, as ZBrush's Trim Dynamic and hPolish. A Trim stroke runs on the processor: the card's Flatten measures its plane under every dab and has no plane to hold.
- Detail: multiresolution subdivision (done, Loop levels you can step between, see **Levels**), then dynamic
  topology (done, first pass: local split, collapse and flip under the brush, Nomad and Sculptris style; see **Dynamic topology**).
- Voxel remesh, for an even mesh after heavy pulling (done, see **Remesh**).
- Masking and hiding: paint a mask, invert, hide parts (done), face sets to work on one part at a time (done, see **Face sets**).
- Symmetry on any axis, radial symmetry (done: see below).
- Matcaps and a studio light, cavity, a wireframe view.
- Open and save: own project format (versioned from the first save, atomic writes, recovery),
  glTF and OBJ in and out.
- Undo that holds a long session within a memory budget, packed (done, see **Undo**).

## Later

- Layers of sculpting (like Nomad's), vertex paint and PBR paint (share Umber's painter?).
- Brushes on the GPU for the rest of the list (Scrape, Polish, Pinch, the carving lines, Stamp, Snake hook, Elastic grab, the auto-masks) and the dispatch chain made shorter (see `gpubrush.rs`).
- Baking normal maps to a low-poly (Umber's baker could do this).
- Send to Umber: sculpt, then paint, in one trip.

## Dynamic topology

Turn it on under **Remesh > Dynamic topology**; a pill on the view says it's on (click it to turn it off). Under each dab
(and each symmetry copy of it) edges longer than the target are split at their middle, edges shorter than 0.4 of it are
joined, and edges are turned where that evens the valences. The target is the brush's width over **Detail** (edges across
the brush, so a bigger brush leaves bigger triangles), or one **Edge** length in model units with **Keep one edge length**.
**Take away detail too** off makes it add only.

- **Time.** One dab gets 0.3 ms for topology (`DAB_BUDGET`); what it didn't reach is still there for the next dab, so a brush much coarser than the mesh wears detail away over a few dabs and never holds a frame (168 ms brush frames in the zigzag bench before, 15 to 17 ms after). Bench, 330k and 1.3M triangles, off against detail 28: brush ms median 0.33 and 0.61 off, 0.60 and 2.37 on.
- **Slots, not renumbering** (`topo.rs`). A split takes a free vertex slot and a free triangle slot; a collapse gives its
  slots back. A free vertex is one no triangle uses; a free triangle has a corner twice (`mesh::is_blank`, `[0,0,0]`). Every
  brush loop, page bound and picking page skips them. No index moves, so the mask, the undo steps and the card's buffers stay
  valid. The mesh is padded to whole pages when it starts (`SculptMesh::pad_pages`).
- **Pages patched, never resorted.** New vertices go to a page near the dab that has free slots (a collapse leaves some),
  else to a new page at the end (`grow_page`), whose bounds grow as it fills; triangles the same (`grow_tri_page`). The
  adjacency is patched a row at a time (`Adjacency::set_tri`, `rebuild_nbrs`; the compressed rows stay for the rest).
- **The card.** `Renderer::make_room` grows the buffers by a quarter when the mesh outgrows them (copied on the card's side),
  and `upload_tris` sends the changed triangle slots, a few hundred bytes a dab, with the vertex pages as before.
- **Layers follow.** A new vertex takes the mask halfway between the two it splits; a collapse keeps the more masked of the
  two, and doesn't move it; wholly masked edges are left alone. A new triangle is in the face set of the one it was split from.
  Any other per-point layer (`layers.rs`: a colour of three channels, a weight, channels of any width side by side) takes the
  mean at a split and at a join that moves the point, is kept in the stroke's undo step (`Step::layers`, `Delta::layers`, packed
  with the rest) and comes back with it; a colour brush adds a channel and nothing in `topo.rs` changes (tested with a colour
  and a weight). A saved colour still needs its own file chunk (the layers go through `tidy.rs` as they are).
- **Undo is a local step.** The stroke's `Step` carries the triangle slots it wrote (what each held before) beside the points
  and masks it changed; `Delta` keeps them as xors and `PackedStep` packs them like the rest, so a stroke costs what it touched
  and not the mesh. Undo never shrinks the arrays: undone clay is empty slots again.
- **Levels.** Turning it on with subdivision levels asks first, and drops them as an undoable topology step (as a
  remesh does). It turns itself off when the model gets levels. Subdivide and export close the empty slots up first (`topo::compact`).
- **Hiding.** Hidden clay is left as it is: no edge with a hidden triangle beside it, or a point of one, is split, joined or turned,
  so the points' hidden bits stay true, and what is made beside it is shown (`Hidden::show_slot`; the bits grow with the slots,
  `Hidden::grow`). Once a mesh has been worked (`SculptMesh::slack`) the card keeps its list of triangles slot for slot with a
  hidden one blanked, instead of packed to the shown ones (`Renderer::slot_order`), so `upload_tris` sends the slots a stroke or
  an undo wrote to where they sit, in the list on screen and in a new one still on its way (`make_room` grows both).
- **Ready before the first dab** (`Topo::prepare`). Padding the last pages, room for 16 more pages in every list a stroke grows
  (`SculptMesh::reserve_pages`, and the spare room in `Dirty` and `Before`), and finding the free slots (a page a core) are
  done when it's turned on or a mesh comes in, not under the first dab: the first dab of a stroke costs 1.1 ms against 0.76 later
  at 1.3M (it was 7.6 ms, 4.7 of them the scan). Undo and redo don't make the free lists stale any more; `Topo::patch` mends the
  pages of the slots a step wrote.
- **A big undo goes in over frames.** `Delta::apply_until` applies a step's points and triangle slots a slice at a time (1024 slots and
  1 ms a frame, `SLICE_TRIS` and `SLICE_US`; the points in the same share as the slots), `History` keeps the step in hand as `slicing` and `busy()` is
  true meanwhile, so sculpting, saves and autosaves wait. A stroke of 330 thousand slots at 1.3M went back in one frame of 74 ms
  (95 with the normals), now it takes a few dozen frames. The slice was 3 ms at first, which left the window's whole frame (the slice, its normals,
  the upload, the draw) at 17 to 20 ms median on a 1.3M model; at 1 ms it is 8.5 to 9.5 (the bench's new **window ms** row; the
  bench's frame ms floors at about 32 under a hidden display, so it can't show this). The card is sent only the pages and slots each slice wrote.
- **A save puts the model in order** (`tidy.rs`, on the worker) and an open does it for a file that isn't (a recovery copy):
  empty slots closed up, the points sorted into tight pages again, the triangles after them, and the mask and any other layer
  with the points and the hidden bits and face sets with the triangles. The window's own mesh keeps its slots.
- **Relax new points** (`Settings::relax`, on by default; **Relax new points** in the menu, `BARRO_DYNTOPO=..+straight` off). A
  split puts its point on the cubic through the edge's ends with their normals as tangents (the chord's middle lifted by an eighth of
  the difference of the tangents' bends, a circle's sag exactly; left on the chord at a crease, and where it's masked), and the
  dab then smooths the points its splits made along the surface, twice, half way to the middle of their neighbours, keeping what
  they stand off it and never turning a triangle over (150 microseconds of its own). On a sphere the new points sit 0.003 inside
  it straight and 0.00006 relaxed.
- **Not done yet:** a colour layer's own brush and file chunk; Grab and Mask strokes skip it (Grab moves the points it took at
  the press, so points made mid-stroke wouldn't follow; Mask paints values, it wants no new detail). Snake hook and Elastic grab
  take it from task 9.

## Snake hook, Elastic grab, falloff and tips

All four go through the shared dab path (`landings()` and `moves()` in `brush.rs`), so symmetry copies, masked
clay (`mesh.free`), Topological reach and undo (one step a stroke) work as for every other brush.

**Snake hook** (`K`, in **Move and mask**). Like Grab it takes hold as the stroke begins and follows the pointer in the plane
it began in, but it isn't a fixed set of points: the hook (a point and a radius) is carried to the pointer in dabs a quarter of
its radius apart, and each dab moves the clay under it along the step it takes, by the falloff and strength. The clay at the
middle goes with the hook and what's round it is drawn after, so the pull is a tendril that grows as it goes. Dabs go through
`dab_with`, so with **Dynamic topology** on the dab's own split-and-collapse pass runs first at the hook, and the points a long, thin tendril
needs are made where it's stretched. With it off (no points to make) the hook stops `HOOK_LIMIT`, three radii, from where it began, so a long drag
can't stretch a few triangles into slivers. A frame lays no more dabs than the dab budget allows (`strokepath::dabs_in`), and a long move in few dabs
takes longer steps instead. Strength is how much of the step the middle takes (1 by default, so the middle goes exactly with the hook).
The hook's **Taper** (`Shape.taper`, kept per brush in `brush-shapes.json` with the falloff, set in the falloff and tip panel) narrows the dabs as the hook goes: `hook_radius` takes the radius
straight down to `HOOK_TIP_LEAST` (0.12) of itself at `HOOK_LIMIT` radii from where it began, and the dabs' spacing follows the smallest radius of a frame's span, so a pulled tuft or horn comes to a point
(`a_hook_with_taper_draws_out_a_tendril_that_is_narrower_at_its_point_than_at_its_root`).

**Elastic grab** (`E`). Grab's hold, with the regularised Kelvinlet of de Goes and James (2017) in place of the falloff: the
bi-scale form, the answer to a point load on an elastic solid at Poisson ratio a half (it can't change volume), with the slow 1/distance
tail of a single Kelvinlet taken out by subtracting a softer one, so it dies off as 1/distance cubed. `kelvin()` gives each held
point a 3 by 3 matrix on the pointer's move (the push along it and the push aside); the matrix is scaled so the point at the middle goes exactly
as far as the pointer, a smooth window takes it to nothing at 2 radii, and the copies of a symmetric grab are added (Kelvinlets add), not averaged.
Pulling a 0.35 radius lump 0.5 out of a unit ball changes its volume by 0.55%, where Grab changes it by 1.5% (`elastic_grab_keeps_the_volume_a_plain_grab_doesnt`).
It reaches 2 rings, so its held list is about 4 times Grab's (175 thousand points to Grab's 44 thousand at level 9, ring 0.26: press 7.8 ms against 1.1, until the held list was kept a page to a chunk instead of copied into one long one: 2.0 ms against 0.6 now, and 1.8 with Topological on when the walk was made while the pointer rested, 13 ms when it is not, a drag frame 1.5 ms against 0.7 before the normals, which cover the pages it moved); use a small ring on a dense model (`elastic_timing`).

**Falloff** (`shape.rs`, `app/brushshape.rs`). Each brush has a `Falloff`: one of five shapes (Smooth, the old one and the
default, which is worked out as it always was; Sphere, Linear, Sharp, Flat) or a curve of up to nine points dragged in the pen curve's editor
(`penprefs::curve_editor_for`, so the same drag, click to add and double-click to remove), read from a table of 65 values. A stroke takes a copy of its brush's `Shape`
as it begins. Dam standard, Crease, Clay buildup, Face set and Elastic grab have their own section and take none. The ring on the clay draws its soft inside
and its half-strength line from the falloff (`Look.rings`), so the shape you picked is the one you see.

**Tips.** A tip is a square picture of weights (0 to 1) laid on the clay in the dab's tangent frame: its sides are the surface's along and across directions at the dab,
half a side is the brush's radius, and a vertex's weight is the picture's value where it falls (bilinear), in place of the falloff. It turns with the pen's lean when the pen leans, else with the stroke's
heading, else it's square to the view (**Turn with the stroke**), or stays square to the view as the stroke began (**Stay square to the view**). The picture's top is the stroke's left, so it reads
upright when you draw to the right. The search reaches 1.415 radii so the corners aren't cut off. Seven tips are made in code
(soft square, diamond, ring, star, cross, stripes, grain), and a greyscale PNG is read on a worker (`png`; colour by brightness, transparency by opacity; padded to a square, cut to 256 each way).
The brushes that take one are Draw, Clay, Inflate, Smooth, Flatten, Scrape, Polish, Pinch, Mask, History and Grab (Grab takes hold in the tip's shape, laid square to the view or turned by the pen's lean as no heading exists yet at a press; Mask and History reach 1.415 radii like the rest). The ring draws the tip's half-strength line as one smooth loop (marching squares over the preview's cells, `surfring::tip_outline`) and tints it smoothly. Brush settings (falloffs, tips) are saved in `brush-shapes.json`
in the config folder as they change, not in the project. `BARRO_FALLOFF=<shape>`, `BARRO_TIP=<name or png path>` and `BARRO_TIP_SPIN=view` set every brush's for a bench or a capture, unsaved.

**Spacing, stitches and seams** (task 160, plush and felt props). Each brush that takes a tip also has a **Spacing** (`Shape::spacing`, kept in `brush-shapes.json` beside the falloff and tip, 0 for the usual): the gap between dabs
along the stroke in radii, 0.15 as Barro comes (`shape::USUAL_GAP`) up to 4 (`WIDEST_GAP`). The Walker already laid dabs a set distance apart along the pen's path in screen space; `App::stroke_gap` hands it the brush's gap
instead of the fixed 0.15 (`lay_along`, `lay_along_to`), and `dab_at` presses a wide-spaced dab harder by `Shape::gain` (the gap over 0.15, a quarter of that, at least 1: three times at two radii), uncapped for Draw and
Inflate, capped at the whole way for the brushes that go part of the way to a target, through `set_merged` for Clay. With **Turn with the stroke** each mark is turned to the stroke's heading as any tip is, so a tip laid at a gap
is a row of separate marks each following the path round a bend. Picking a tip made to be laid that way (`tips::suggested_gap`: Running stitch 2, Cross stitch 1.6, Blanket stitch 1.8) sets the spacing to its own; picking
one that isn't takes a spacing the last tip set off again, and a spacing you set yourself stays. The slider reads **Line** at its least. `BARRO_TIP_GAP=<radii>` sets every brush's, unsaved. Fabric gained seven tips:
Running stitch, Cross stitch, Blanket stitch (one mark each, the loop of the blanket stitch fading at its ends so a row's loops join), **Seam** (a round puffed lip either side of a bare channel 0.4 of a radius wide, for Draw), and the fold tips Folds
(three broad soft ridges of different widths side by side), Pleats (three, each a smooth ramp and a crisp drop, all facing one way) and Gathers (ridges fanning out from a tight seam on the left).
**Why a line tip is drawn across and not along** (the first Seam, Folds and Pleats looked lumpy, a smear and spiky fins): a stroke lays the tip at every dab, 0.15 of a radius apart, and sums them, so what the tip
does along the stroke is averaged out (a ridge that wandered along the tip, as Folds did, came out as a smear, and a pattern fixed to the tip's x is just blurred) and only what is across it is read back. So these three are a
level profile across (`tips::lip`) times a window along that is flat to 0.45 of a radius and eases to nothing at the ends (`along_the_stroke`), which sum to a level ridge with rounded ends. Their features are broad
(pleats 0.67 of a radius apart with a drop 0.13 across, folds 0.8 to 1 across, the outer pleats faded) so that a mesh a tenth of a radius to an edge and a hand's wobble, which swings the tip about each dab by its heading, don't
scatter them as the old creases, a third of a radius apart and a twentieth across, were. They are also the tips `tips::lays_along` names, which **wait for the stroke to have a heading** (`Stroke::waits_for_heading`: nothing is laid for the first third of a
radius, on the card too, which is given a dab with no copies) as Dam standard and Crease do, because the first dabs, square to the view as no heading yet, left a stub across the start. A pen that leans turns the tip at once and
lays from the first dab. What the tip can't do is vary along the stroke (folds that widen as they go): that would need the stroke's own length handed to the tip, on the card as well. `src/tipcheck_tests.rs` has the checks and
the pictures (see TESTING.md).
A tip can only lay (0 to 1), so the groove of a seam is a brush of its own, **Seam**
(Carve group, no key: S is Silhouette's; `carve` in `brush.rs` with a groove 0.3 of the half width, lips standing 0.9 of a layer and a width of 0.8 radii; Alt raises a piped ridge with a dip either side). It follows the
stroke's heading as Dam standard and Crease do, so it waits for a little travel. Sew along it with Draw and a stitch tip at the seam's edge. `src/stitch_tests.rs` has the tests (see TESTING.md).

Brush ms at level 9 (5.2 million triangles; median over the five wavy strokes, then the fast zigzags; the machine was shared, so read the
spread): Draw 1.9 and 9.6 before, 1.9 and 6.0 after (no cost for the falloff or the tip's existence); Draw with the Star tip 1.1 and 6.2; Elastic grab 1.3 and 2.7
(a press of 21 ms for the first, 3 to 5 after, normals 7.5 median); Snake hook 0.55 and 5.6; Snake hook with dynamic topology (detail 28) 2.1 and 8.3.

### Printing sizes and export (`units.rs`, `figures.rs`, `io/print.rs`, `app/printing.rs`)

- **The unit** is what a 1 in the model means: millimetres by default, or cm, m, inches. It's a label: changing it moves no point. It's saved in the project's settings (`print.unit`), so a model made at 60 reads 60 mm next time.
- **The readout** is the box round everything that shows, width x depth x height, from the page bounds the mesh already keeps (`scene::bounds`), so it follows a stroke at no cost. A click on it opens **Set size**.
- **Set size** scales the active object by the number that brings one side (height, width, depth, longest) to what you typed ("28", "2.8 cm" and "1.8 m" all work), about the bottom or middle of its box, its own origin or the scene's, as one undo step (`push_place`), and the view follows the model.
- **The figures** are ghosts drawn through the objects' own pass: each is a mesh in millimetres parked on the card under a reserved id (`Figure::id`), placed by a matrix beside the model's box, so changing the unit or the model uploads nothing. Turning one on frames the view on the model and the figures.
- **World brush size** reads in the unit ("5.0 mm wide": the ring's diameter times the object's scale).
- **Export** (File > Export > STL, 3MF, OBJ) asks first: the unit of the file (an STL's numbers are read as mm by slicers; a 3MF says its unit), stand it up (y up to z up, a quarter turn, no mirroring), leave out what's hidden, thin it (a copy through `decimate::decimate`, the model isn't touched), join the objects (3MF), keep face sets (OBJ groups, 3MF base materials). It runs on a worker through `atomic::write`; a 3MF is a zip whose entries each carry a CRC32. Checked with lib3mf in strict mode (units, manifold and oriented, materials, build items) and by round-trip tests. A 1.3 million triangle model writes in 0.07 s as STL, 0.9 s as 3MF and 0.65 s thinned to 10% as a 3MF.
- `BARRO_PRINT=cm+mini28+mini32+coin+hand+noreadout` opens with that unit and those figures, for captures.

### Print checks, cut and key, hollow (`printcheck.rs`, `printkey.rs`, `hollow.rs`, `app/print*.rs`)

- **Print check** (Print menu) runs on a worker over a copy of the model and never in the sculpting loop. Passes, timed separately (a lumpy sphere of 5.2 million triangles with 18 thousand open edges: edges and rings 238 ms, points 64, parts 246, tree 279, crossings 539, walls 385: 1.75 s in all; 1.3 million 0.33 s, 330 thousand 77 ms; `cargo test --release print_check_timing -- --ignored --nocapture`). The wall rays reach four times the limit, so the slider can move without a new check.
- **The tint** is a number a point in the vertex the card already has for face sets (`SculptMesh::heat` stands in for the sets' slot while it's there): 1 to 200 is a wall's heat, 241 to 244 are the marks. `check_tint` in `clay.wgsl` turns it to a colour and a uniform says which kinds show, so ticking one costs nothing. Showing or clearing a check restreams the mesh (a slice a frame, the old on screen until the new is whole). It is never saved or put in undo, and a model whose triangles change drops it.
- **Fixes** (all one undo step through `adopt_mesh`): close holes up to a width (a flat even cap in a face set of its own), thicken (each thin point moves out by what the wall lacks, spread to its neighbours and never less than its own; only the masked area if asked), mask the thin parts, and a remesh for the non-manifold, flipped and crossing (it hands the model to the voxel remesh).
- **Cut and key**: a plane (axis, position, tilt) shown as a sheet, **Split here** cuts it with `cutparts` into the part that stays and a piece that becomes an object, then keys the biggest flat cap: pegs on a grid by distance from the cap's edge (or placed by hand on the sheet), a peg no longer than 70 per cent of the room behind it. The Cut tool's own splits are keyed too when ticked. Peg and socket volumes are tested against pi r^2 L and the grown one.
- **Hollow** needs a closed model (it says so if not). 60 mm across at 2 mm wall: a 0.67 mm voxel (a third of the wall), 0.9 million samples, 106 ms on 330 thousand triangles in, 190 ms with two drain holes; every cavity point is within 0.2 mm of the asked wall, and the print check reads the wall at 1.8 to 2.3.
- **Connectors, fit and magnets** (tasks 95 to 97): the **Cut and key** panel has a **Shape** list (round, keyed, square, hex, triangle, frustum, snap-fit, dovetail, puzzle key), **Size**, **Depth**, **Turn** and **Clearance**, a **Dowel** tick for the shapes that can be one (a socket in each part and the dowel a new object beside the model, one undo step with the split), **Fit to the printer** (FDM with a nozzle, or resin with a layer height: the clearance follows, half the nozzle or 0.1 mm and the layer; **Make a test coupon** is a new object of six holes and six pegs at 0.05 mm steps from 0.05 below the clearance, each labelled in hundredths) and **Magnet pockets** (3 x 2, 5 x 2, 6 x 3, 8 x 3 mm or your own, a glue room that widens and deepens the pocket, placed clear of the connectors, by hand if wanted; **Sink into the underside** does a base's flat underside without a cut). A slide is a rail along the face as far as it can run from the place, its groove grown by the clearance and open through the rim. The shapes, turn and size are tested closed and the right volume (`cargo test --release connectors printkey printfit`).
- **Split to fit, labels and bases** (tasks 98 to 100, and the slit of 95a): **Split to fit** takes a printer from the list (FDM and resin, with their build volumes) or a width, depth and height of your own in the unit, and plans on a worker over a copy of the model (`splitfit::plan`, with the wall thickness from `printcheck::wall_thickness`): a region that doesn't fit is cut across its worst axis (with **Parts may be printed turned**, the longest side to the volume's longest), the pieces can't be longer than the volume less the peg that stands out of each cut face, which leaves a window for the cut; each place in it is scored from the cross section there (one pass over the region's triangles: the outline's length, how much of it runs through walls thinner than the limit, how near it runs to the border of a face set), and the cheapest is taken, with a small pull to an even split. Each place is looked at 0.4137 of the way into its bin, not the middle, so a model mirrored about a whole number is never cut exactly through its seam (a plane through a row of points reads as empty). The plan is tinted on the clay (`SculptMesh::heat`, slots by part number), with a number on each part and the cut planes as sheets; **Split into N parts** cuts as planned (`splitfit::execute`: each cut a keyed split, the pegs on the upper part, a cut across several limbs keyed on each face, the dowels of all the cuts laid together), labels each part with its number (**Number the parts**, sunk or raised, with a text before and "3/7" if asked) and makes the parts objects, one undo step; part 1 stays the object in hand. A figure 300 mm tall of 5.5 million triangles into 120 x 150 x 120 mm: see the bench in `docs/TESTING.md`.
- **Labels** (`stroketext.rs`, `printlabel.rs`): **Cut and key > Labels** numbers the two parts of a split 1 and 2 (with a text before), and **Label the underside** sinks a text into a flat underside. Letters are 2.5 to 10 mm tall (as big as the face has room for), the pen a sixth of the height and never under half a millimetre, sunk 0.5 mm by default (never more than a third of the part behind), and turned in steps of 15 degrees from upright (the way up in the world; on a face looking along y, towards the front). A face with no room for the smallest letters is left unlabelled and the line says so.
- **Base** (`printbase.rs`): round, oval, square or hex (25, 28, 32, 40, 50, 60 mm or your own; an oval is a stretch longer than wide), thick and bevelled, under the figure's lowest point and centred on its feet (the box round the points in the lowest 4 per cent). **Sunk into the base** joins the figure to it by `boolean.rs` (the base's top at the figure's lowest point plus the sink); **On a peg** puts pegs (round, up into each foot where there is solid enough above the sole, found by rays) on the base and sockets grown by the clearance in the figure, the base a new object. A rim label is wrapped round the front wall (the wall's own curve, an oval's at its flattest), or goes under; a magnet pocket goes under, before the label so the letters keep clear. The base's top and foot are rings, not a fan to the middle, so a figure joined to it doesn't cut slivers.
- **Snap-fit slit and flat dowels** (95a): a snap-fit peg has a slit a fifth of its width down its middle from the tip to a fifth of the way up (`printkey::snap_plug`, the plug minus a box by `boolean.rs`), so the halves squeeze as the ridge passes the socket's lip. Dowels lie on their sides in a grid beside the model, resting on its lowest y (`printkey::lay_dowels`), ready for a plate.
- **Drain suggestions** (task 91): in the **Hollow** panel, **Find cavities** (on a worker) reads the cavities by their negative volume and gives each a drain at its lowest place and a vent at its highest for the way the model stands in the view; the hole goes straight along up from that place to the outside, and among the cavity's points within half a hole of the extreme the one with the shortest wall is taken. They're rings on the model with an arrow (down for a drain, up for a vent); tick to keep, **Move** then a click to put one elsewhere, **Drill** cuts the kept ones (`printdrain::drill`: a ray in from each marker finds the cavity wall it meets and the prism stops just past it; a hole that meets none is left out and counted) in one undo step. A cavity with no way out above or below says so. A cavity that already has a hole is one surface with the skin, so its volume says nothing: `open_cavities` finds it by a ray from each triangle along its normal (a sixteenth of the triangles first, so a model with no such cavity costs a sixteenth), takes the regions of triangles whose rays are blocked and whose edge with the rest is short against their area, absorbs the small patches that look straight down a hole, and counts the mouths; one in the lower third drains it and one in the upper third vents it, and only the missing one is suggested (task 91's follow-up). `drill` knows these cavities too. 2.6 million triangles (a hollow ball's two shells) 0.5 s, 10.5 million 1.8 s (`cargo test --release drain_timing -- --ignored --nocapture`).
- **Overhangs and a better way up** (task 102, FDM): the Print check's **How it stands** has FDM and Resin. **Overhangs** tint each point by its worst face past the angle (45 degrees from upright to begin with; 201 to 240 in the tint, orange to deep red; a face whose points are all within 0.25 mm of the lowest is on the bed and isn't one), join the faces into patches to step to, and are looked at again by themselves when the model is turned or the angle moves. **Suggest a way to stand it** tries the model's six axes, how it stands, 96 directions all round and its eight biggest flat faces laid down on a sample of 200 thousand faces, keeps the best twelve and casts rays down from the faces that need support (to see which land on the model and not the bed), then measures the best three, and how it stands, on every face; **Turn to this** turns the model about its middle (one undo step). Only a way that beats how it stands is shown.
- **Islands and suction cups** (task 102, resin): **Look for islands and cups** cuts the model on a worker into columns (0.4 mm, grown to keep to 400 thousand) and layers (0.2 mm, grown to 1500), a ray up each column saying where the solid is (so the model has to be closed). In each layer an **island** is a piece of the solid with nothing under it in the layer before (the first layer is on the plate); a **suction cup** is a hole in the layer (void not joined to the edge) that is open on top in the layer above and has a floor below it, down to a layer that is mostly solid; one that reaches air first is a hole through. Up is away from the plate, as a slicer shows it, so a cup is a hollow open upwards. The layers are looked at in parallel. Islands are painted where they start (lime), cups inside (pink). The figure at 300 mm and 5.4 million triangles: 25 islands (toes, mostly) and 3 cups (the mouth and the ears), 0.7 s.
- **Plate** (task 101): **Print > Plate** takes a printer from the Split to fit list (or a size) with a gap between parts and a margin, and lays out every part that goes into an export on a worker (`printplate::lay_out`): each on its cut face if that rests on the bed (a face set that is that one flat face is a cut; with pegs standing out of it, it doesn't rest, so the part takes its largest flat face that does, and if none does the way that puts most of it on the plate), or the face you picked, then turned about the vertical to the smallest box, then packed (max-rects, best short side fit, a quarter turn allowed) on as many plates as it takes; a part too big for a plate has one to itself and says so. The objects are moved (dowels too, as they are objects), the plates drawn on the floor, **Put back** undoes it. **Export plates as STL** (or 3MF) opens the export dialog, and one file is written for each plate (`io::print::export_plates`: `name-plate-1.stl`, and so on, each plate's x taken back to the first plate's place). A five-part split of the 5.4 million triangle figure into 120 x 150 x 120: 0.19 s to lay out.
- `BARRO_ORIENT=fdm+tilt90+over+search+turn1+look60`, `resin+layers+step=islands`, `BARRO_PLATE=elegoo+go+largest+spacing5` and `BARRO_HOLLOW=2+go+suggest+drill` open these panels on demo models, for the captures (`scripts/captures/print-orient.sh`, `print-plate.sh`).
- `BARRO_PRINTFIT=120x120x150+turn+raised+nolabels+nothin+noborders+nosmall+nospread+plan+go` opens **Split to fit** (a volume as width x depth x height in mm; `plan` plans by itself, `go` splits when planned) and `BARRO_PRINTBASE=oval32+peg+label=ORC_7+raised+under+magnet+sink2+nolabel+go` opens **Base**, and `BARRO_FIGURE_MM=300` makes `BARRO_FIGURE=male` that tall in millimetres (a printable size); `BARRO_PRINTCUT` also takes `label` and `raised` for a split's numbers. `scripts/captures/print-fit.sh` and `print-base.sh` drive them.
- **Joints that move** (task 103; `joints.rs`, `app/joints.rs`): the **Cut and key** panel's **Joints that move** cuts a **ball joint** or a **hinge** into the model, along the panel's plane (**Cut a joint here**), at the skeleton's lit joint, or at every limb joint and the neck (**At all joints**, a hinge at elbows and knees if ticked: each cut goes in whichever part the joint is in, so the parts nest). The cut is across the bone a third of the way from the joint. The socket goes in the part with more room behind the cut; the ball (or the hinge's barrel, with a web, pins and stops) is joined to the other, which is pulled back from the cut by the **swing room** (auto: the least that lets it turn 25 degrees) in a second parallel cut. Everything is lofts of rings drawn about one middle (`stack`), so each is one closed solid and one boolean (the cavity subtracted, the ball joined). The ball is its radius across, the cavity is the ball grown by the **gap** (the printer's clearance less **Tighter by**, never under a quarter of it) about the same middle, so the gap is the same all round; the opening at the cut face is 0.88 of the ball's radius, so it can't come out. FDM: the roof is a 45 degree cone to a small flat, the ball stands on a 45 degree cone to its neck, a hinge's bore is a teardrop and its stops at most 45 degrees (rings have a point every 5 degrees, so a stop is snapped to 5), so nothing inside overhangs past 45 degrees; resin gets round shapes and a note. The swing is measured (the ball's own outline turned a degree at a time against the cavity, and the cut faces' rim against each other) and said. A joint too big for the cap, the depth behind it or the other part is made smaller until it fits (down to 1.2 mm), else it says why. Tested: closed and the right way out, the opening smaller than the ball, the gap uniform to 0.001, no overhang past 45 degrees in the FDM shapes, a hinge's barrel wider than its bore's opening, and a cut into a rod closed for both kinds and both sockets (`cargo test --release joints`; `JOINT_DEMO_DIR=<dir> cargo test --release joint_demo -- --ignored --nocapture` writes a neck ball joint and a knee hinge of the starter man, opened along their axes, as OBJs). A limb held against the body (a shoulder with the arm down) is cut with the body's cap as one face, so the swing room it needs is big: pose the arm away first.
- `BARRO_PRINTCUT` also takes `ball`, `hinge`, `jsize<mm>`, `jswing<mm>`, `jtight<mm>`, `jstop<deg>`, `jturn<deg>`, `jpiece`, `jstays`, `jgo` (a joint along the plane), `jlit` (at the lit joint) and `jall<frames>` (at every limb joint, after that many frames); `BARRO_FIGURE_MM=180` makes a starter figure print-sized.
- `BARRO_PRINTCUT` also takes `round|keyed|square|hex|triangle|frustum|snap|dovetail|puzzle`, `size9`, `depth6`, `count2`, `turn30`, `dowel`, `magnets` (magnets alone) or `magnet2` (with the connectors; 0 to 3 the presets), `pairs2`, `fdm`, `coupon` and `under` (a coupon, or magnets in the underside, by themselves).
- `BARRO_PRINTDEMO=check|egg|ball`, `BARRO_CHECK=thin1+only=holes+fix=close`, `BARRO_PRINTCUT=y50+keyed+go+apart` and `BARRO_HOLLOW=2+drains+go` open the panels on demo models and do the work by themselves, for captures (`scripts/captures/print-*.sh`).

## The tip library and vector displacement stamps (`tips.rs`, `tipspanel.rs`, `vdm.rs`, `app/tipwork.rs`)

**The library.** The **Tips and stamps** panel (the stack beside the brushes, folded to its title; in compact its own **Tips** icon on the rail) shows every tip as a thumbnail: click one to put it
on the brush in hand (Shift+click, or any brush that takes none, puts it on every brush that does), **Round (no tip)** takes it off. Groups: Shapes (the first seven), Skin, Stone, Fabric, Scales, Fur, Wood,
Ornament and Mine (yours). The search box finds by name, group and words a person would use (`lizard`, `denim`, `timber`, `rivets` finding Rivet). Hover a tile and click its star to favourite it; a right click on
one of yours moves it to another group, renames it or deletes it. **Bring in a picture...** reads a greyscale PNG (8 or 16 bit), EXR or TIFF (8, 16 bit or float; a colour one by its brightness) on a worker and keeps it
in Mine as a 16-bit PNG no bigger than 256 across (`tips/` in the config folder), so a huge picture is read once. The falloff and tip panel's tip list has **Browse the library...**. Forty-nine tips are made in code
(`tips::GENERATED`, each a function of x and y that is nothing at its edge; `cargo test --release tips` checks that each has something in it and is nothing at the rim, and
`BARRO_SHEET=<png> cargo test --release contact_sheet -- --ignored` draws them all on one sheet to look at), so nothing needs a licence. The Fur group (Clump, Tuft, Fur swirl, Fringe, Locks, Pelt) is lobes that narrow from a full root to a point, built from one `lobe` function, with the Fur tuft stamp in `vdm.rs` for a tuft that leans over. A tip's weight is how much the brush does: Pores, Cracks and Craters are dots and lines that Draw raises and Alt digs in.

**Stamps.** A stamp (`Vdm`) is `side` by `side` offsets (three f32 a texel, the biggest side 256) in the tip's tangent frame: along the stroke, across it, and out of the surface, in units of half the stamp's side, so it
is as big as the brush. The picture's top is the stroke's left, as a tip's is. The **Stamp** brush (Carve group; no key until you give it one in the key editor) lays one whole through the shared dab path
(`Stroke::restamp` then `dab_with`, `stamp_moves` in `brush.rs`): a vertex moves by the offset where it falls, sideways as well as up, scaled by the brush's size and the strength (pen pressure counts, Alt turns the outward part
inwards), by the mask and by the auto-masks, once per symmetry copy (a mirrored copy is the stamp's mirror image: its across axis is flipped). A press lays it at the ring's size, turned square to the view (or by the pen's lean).
**DragRect**: drag from the press and the distance is the size and the way you drag is the way it turns (past 6 points; back inside it, it goes back to the ring's size). Each re-lay takes back what the last laid (the stroke keeps the clay as it began, `before`), so it is one undo step and a
drag costs about what one stamp of that size does. The Stamp brush is **I**; the library's own keys (`keymap.rs`) are **Y** (the panel open or away), **Shift+Y** (Cut from the model) and **Alt+Y** (star the stamp or tip in hand), and the quick menu has a **Tips and stamps** place and the Stamp brush in its usual ring (`radial.rs`). Four are made in code (Dome, Spike, Curled horn, Fin).

**Laid over frames** (`brush/stampsweep.rs`, `app/tipwork.rs`). The window doesn't lay the stamp in the event: `stamp_tick` does, once a frame, as a `Sweep` that goes over the footprint's pages (and the pages the last lay changed) a few at a time: it takes each page's points back to where
the stroke found them (`before`, which the Stamp stroke now keeps indexed), then lays the stamp on them, and the frame's normals, bounds and upload cover just those pages. A footprint of 40 pages or fewer (`DIRECT_PAGES`) is done in the frame it is asked in; a bigger one takes what a frame can hold (the pose release's pacing:
1.5 to 3 ms of slice, sized from how many times a slice the whole frame has cost lately), and the drag shows it arriving. A lay of another size waits for the one in hand to be whole (so no page is ever shown half way between two sizes), and the stroke ends when the last lay is whole: the pointer letting go holds the stroke open until then.
The normal each copy stands on is found at the stroke's first lay and kept, so a bigger lay stands as the first did and doesn't lean further with every re-lay. Backface masking and the topological walk look at the whole footprint at once, so with either on the stamp is laid in one go as it was (`restamp`).

**Dynamic topology under a stamp.** With it on, the points under the stamp are split to the detail (`Settings::target` for the stamp's radius, edges longer than it, no joining) before the first lay, and again when the drag lets go if it grew past what was split: the lay is taken back first (a point born on laid clay would be born in the wrong
place), the bigger footprint split, and the stamp laid again on the new points. Nothing is split during the drag itself, which is laid on the points there are. One undo takes the stamp and its triangles away together, like any dynamic topology stroke.
Stamps come in as an EXR (red along, green towards the picture's top, blue out of the surface, the way ZBrush and Blender bake them; any size, any shape, averaged down to 256) or Barro's `.bvdm` (`BVDM`, a version, the side, lz4 of the f32s), and any can be saved as an EXR (right click, **Save as EXR...**).

**Cut from the model.** The button, then a click on the clay: the square under the pointer (as big as the ring, square to the view) is kept as a stamp, 128 across. The window copies out the points in the
square and a fifth round it (`vdm::Gathered::of`, quick), and a worker does the rest (`Gathered::cut`, up to 3 seconds), so a fine patch never holds a frame. Those points are relaxed with their rim (outside 0.92 of the half side) held:
along the ground each goes to the average of its neighbours (a harmonic solve, so the points are spread evenly and never fold over), and its height above the ground is a thin plate's (`L h = y`, `L y = 0` with the held points' own Laplacian at its edge), so a ball's face keeps
its curve and only the bump goes. Both are sparse systems solved by conjugate gradients on all cores (about as many rounds as the square is edges across: 60 ms for 80 thousand triangles, 0.5 s for 1.3 million). Each smoothed triangle is laid on the stamp's grid by where its smoothed points
stand, carrying what each point stands proud of its smoothed self (sideways too, in the frame) across it; gaps are filled from their neighbours, the offsets are blurred twice (a tall horn's tip is a few texels, and a stamp laid from the bare values folds over there) and eased to nothing at the edge so it lays down with
no step. What lies outside the square is held, and part of a horn there is part of the ground, so a square that took in only part of one is **grown**: when it has cut something, the square is tried again 1.6 times as big with its middle moved to where the stamp's height was (`Vdm::heart`, `Patch::grown`), up to three times, until the feature stops getting taller (within a tenth); the ring needn't be over the whole horn with ground round it, only over some of it. A square with nothing standing out of it says so and keeps nothing. The test cuts a leaning bump from one sheet and stamps it on
another: the same height and the same lean to 0.04, and another cuts a bump from a ball and finds none of the ball's own curve in it.

Stamp dab at level 9 (5.2 million triangles, a 60 point ring, `BARRO_BENCH=9 BARRO_BENCH_REACH=0`, the press frame with its normals): 15.3 then 7.6, 5.0, 3.8 and 3.8 ms for the Stamp brush, 13.4 then 5.2, 4.4, 4.7 and 4.4 for Draw in the same session. Dragging one out
to the ring's size (`BARRO_BENCH_REACH=60`): 1.6 ms of brush and 2.4 ms of normals a frame, median. A stamp dragged out to the size of the whole ball (`BARRO_BENCH_REACH=400`) was 26 ms of brush and 170 ms of normals in one frame (the bench's own worst, taken under load: brush 116 and normals 257 ms); laid over frames it is a median of about 2 ms of brush, 1 to 2 ms of normals and 6 ms of the window's thread, the window's thread being what the bench's **window ms** line reports for the strokes (the whole frame's work less the wait for the card).

`BARRO_STAMP=<name>` picks a stamp (not saved), `BARRO_BENCH_REACH=<points>` keeps the bench's strokes within that far of where they press (0 is a press and no more: a stamp dab), and `scripts/captures/tips-textures.sh`,
`stamps.sh` and `dragrect.sh` are the captures.

## Pen displays: the layout and the quick menu (`layout.rs`, `radial.rs`, `app/quick.rs`)

Barro runs from an 8-inch pen display at 1280 x 800 to a big monitor, with a hand resting on the glass. **View > Screen and pen** has the settings, kept in `layout.json` (the quick menu's in `radial.json`); `BARRO_SCALE=1.5`, `BARRO_HAND=left`, `BARRO_COMPACT=on|off`, `BARRO_LARGE=on|off` and `BARRO_RADIAL=<name>,<name>,...` set them for a capture and are never saved.

- **Scale.** Auto leaves a system that already scales (1.25 and over) alone, and otherwise reads the X server's dots per inch (`screen_dpi`: its pixels against its millimetres, which on a lone pen display is the display's own and on several monitors is the server's 96) in quarter steps from 100% to 200%. Or pick 100% to 300%. It is egui's zoom factor, so everything follows.
- **Hand.** The panels dock on the side away from the pen hand, so it never rests on one: right-handed puts the brushes at the left edge and Objects, Layers and Pictures in a second column beside them, and the gizmo and the corner card go to the right; left-handed is the mirror. Every panel asks `layout::dock(ctx)` for its place (`tools_pos`, `stack_pos`, `beside_pos`), and the pills, the history strip and the notes along the bottom (`layout::note`) sit in what the columns leave. The brushes go two to a row when the view is too short for one column.
- **Compact.** A window under 1000 x 640 points (an 8-inch display at 150% is 853 x 533) folds the panels to a rail of named icons down the docked edge, with the one you tap open beside it and the rest away (taking a brush closes the brushes). A greyed icon says why (a curve has no falloff). The top bar's menus fold under one **Menu** whenever the bar drawn in full is wider than the window (it measures itself, so a new menu never overflows it): that is under about 1500 points today.
- **Large targets.** Rows 34 points and buttons 38, on by Auto in compact.
- **The quick menu.** Hold the pen's barrel button (the key table's `QuickMenu` action, `keymap.rs`: as it comes both barrel buttons and **`**, and the Blender and ZBrush presets give the first barrel button to turning the view; X11 raw buttons 2, 3, 8 and 9 from the pen's own device are barrel buttons 1 to 4, and Wayland's stylus buttons the same, via `penbuttons.rs`) or hold **`** (every letter is taken) and a ring of twelve places opens round the pen. **Flick** the way of one and let go (the button, the key, or the pen's tip lifting): the direction alone picks, not the distance, with 16 points of dead zone. A tap with the pen still leaves it open to tap one (also **View > Screen and pen > Open it now** and the rail's **Quick**, for a pen with no button); Escape or a tap in the middle puts it away. While it is up and for 0.3 s after, the stroke, the turning of the view and the right click the barrel button sends stand aside. The usual twelve, clockwise from the top: Draw, Clay, Stronger, Bigger, Invert mask, Redo, Symmetry, Undo, Softer, Smaller, Grab, Smooth; **Choose what is on it** changes any, and a line says what a pick did.
