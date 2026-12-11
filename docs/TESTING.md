# Testing, benches and captures

## Unit tests

```bash
cargo test --release
```

The remesh and the blend of every shipped starter at three voxel sizes (closed, no doubled edge, no pinched point by the print check's own counters),
the mesh (closed, paged, tight pages, picking, normals), the brushes (Draw builds out and undo
puts it back, inverted Draw digs, Smooth takes out a spike), the camera and the pen curve, the file formats (a `.barro` round trip, a cut-short or flipped
file refused, a newer version named, OBJ, STL and glTF in and out (sculpt layers as morph targets: exact deltas and names, a lower level's, sparse and empty ones, a file from outside, the Export dialog's, painted and rigged files; `cargo test morph`), welding, atomic writes,
the autosave timing and the recovery list). `cargo test --release timing -- --ignored
--nocapture` times saving and opening at 330 thousand, 1.3 and 5.2 million triangles. the undo history (a packed step comes back bit for bit, only the top step stays unpacked, the budget lets the oldest go and keeps the newest, several objects' histories sharing one budget (the oldest step of any goes, each keeps its newest, pins count), undoing a split taking its new object away and redoing it bringing it back, mask steps, and a swapped-in different mesh undone and redone with strokes either side; `cargo test --release history_timing -- --ignored --nocapture` times packing a million-point step), the updater (versions, picking the file for each system, checksums, unpacking and swapping a
tarball, a zip and a Mac app, and a whole check, download and install against a server on this
machine, including a wrong checksum, a wrong size and a cancel). Painted colour: a Paint stroke colours only under the brush, never moves the clay, rubs off inverted and undoes and redoes exactly; Fill and Clear
keep off masked clay; a soft brush gets all the way to the colour and never past; two points mix by how much paint each has; paint on one half of a
ball stays on that half through a remesh; Keep sharp edges on a cube and on a box with a 45 degree bevel, each turned 35 degrees about the vertical and 25 about the horizontal and put three places against the lattice, at 22 and 40 voxels across (`sharp_keeps_the_edges_of_turned_shapes_straight`: the worst distance of points along the true edges from the new surface under a tenth of a voxel, corners under 0.2, every point on the old surface, volume within 0.3 percent, closed; `--nocapture` prints the same for the default beside it), and no more folded edges on the shipped figures than a few times the default's; paint and a finer level's paint come back with a `.barro` (version 13) and stepping up gives the fine
paint back exactly; `COLOR_0` goes out and comes back with its amount exact and its colour within a few steps. Every shader is read and checked by naga as
the app puts it together (`every_shader_reads_and_holds_together`), so a shader that won't build (a reserved word such as `from` as a name, a type that doesn't
match) shows as one plain failure here and not as every card test failing at once. None of these need a GPU, so they run anywhere.

No test's result may depend on the machine's clock. A test that waits on the undo worker makes its history with `testwait::history` and waits with `testwait::until` (`src/testwait.rs`): the worker rings a bell each time it finishes a job and the test sleeps on the bell, so a starved machine is waited for and there is no deadline to miss (it fails only after ten minutes of silence, a hang). A test that wants nothing to arrive waits on the worker's count of jobs, never on a sleep. Nothing a test does may set a process-wide value (`smooth::set_angle` refuses to run in a test, and the recovery folder is passed to `recoverable_in`, not set through `BARRO_RECOVERY_DIR`). In the app, work that stops on a clock is only ever pacing that picks up where it left off; the one that cut a result short (the cap's height solve) now stops on a count of work.

`src/gpubrush.rs` has the brushes on the card checked against the processor: Draw, Clay (its height cap), Inflate, Smooth, Flatten, Mask and Grab, with symmetry copies at and away from the plane and with a tip, each run both ways on the same bumpy sphere with a masked patch and compared (points within 2e-4, normals within 2e-3, the card's page bounds against the points; the mask to a few 255ths, since the card keeps it in a byte). `BARRO_GPU_BRUSH=on` (or `off`, or a triangle count) decides which models sculpt on the card, so the bench can run either way: `BARRO_GPU_BRUSH=on BARRO_BENCH_WARM_UP=900 BARRO_BENCH=10 ...` (the model goes over a slice a frame before strokes can use it, so give it warm up frames; the log says `brushes on the card` when it is whole). With it on the bench's **brush ms** is the input, the hand over and the card's own time, waited for. A press that comes while the last stroke is still owed pages waits on the card, not in the window: `gpu_brush_a_stroke_begun_before_the_last_is_in_keeps_each_undo_its_own` checks each read lands in the right stroke's undo, and `cargo test --release gpu_brush_press_timing -- --ignored --nocapture` times that press at 21 million triangles (`GPU_PRESS_LEVEL` for another detail) against waiting for the pages and against no press at all. The bench's **fast starts ms** is each fast zigzag's first frame, pressed the frame after the last lifted; under a hidden display the frames are slow enough that the card has caught up by then, so the timing test is the one that shows the wait.

The tests that draw are in `src/gputests.rs` and are named `gpu_...`: a level 5 sphere is drawn
offscreen and the picture read back (not empty, ground in the corners, shaded, the same twice), and a
Draw dab changes the pixels where it landed and none further out. They run on whatever card there is,
with no card they say so and pass, and `BARRO_GPU_TESTS=required` makes a missing card a failure.
Run them one at a time, on a quiet card (in parallel on a busy GPU they fail in dozens, Umber's
experience; a lock inside the program keeps the three apart, but not from a game):

```bash
cargo test --release gpu_ -- --test-threads=1
# the software card CI uses, with no GPU in the way (mesa-vulkan-drivers; the path varies by system):
VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json WGPU_BACKEND=vulkan BARRO_GPU_TESTS=required cargo test --release gpu_ -- --test-threads=1
```

**Blender** (needs Blender 4.2 or newer, found at `$BLENDER`, in `/mnt/109313D2109313D2/lutris-applications/blender` or on the PATH; only ever run in its background mode):
`blender -b --factory-startup -P tools/blender/tests/replies.py` checks what the add-on does with a reply written by hand (the shape key, moving the points, replacing the
mesh, the mask, the face sets, and refusing what it should), with no GPU and in about a second. `scripts/blender-roundtrip.sh [level]` is the whole trip with the real Barro on a
hidden display: Blender sends a sphere (moved, turned, stretched, with a modifier, UVs and a material), Barro opens it from `--from-blender` and sculpts it with the bench's
scripted strokes, writes its reply when they end, and Blender brings it back and checks that the change landed (points moved, the rest exactly where they were), that the
vertex count and order held, and that the object kept its name, place, modifiers, UVs and material. It takes about 90 seconds and the GPU, so run it under the shared lock with
a timeout; it has a timeout of its own (`TIMEOUT`, 420 s). Neither runs on CI, which has no Blender. `replies.py` also covers task 50b (a replaced mesh keeps its UVs and the material
of each face, matched by name; the sculpt of a Subdivision Surface mesh comes back as a Multires level, new or already there) and reads `target/blender-sample-reply.glb`, which
`cargo test` writes, so what Rust writes and Python reads are checked against each other.

**Umber** (task 109): `cargo test umber unwrap transfer painted` need no GPU and no Umber (the whole trip with a stand-in for Umber's painting: send a copy, write it painted with its
triangles reordered and its points split, bring it back over the sculpt; the sculpt layers sent as morph targets, with and without an unwrap's seams). The real thing: `scripts/captures/umber-look.sh` drives File > Send to Umber on a hidden display with
`scripts/captures/umber/fake-umber.sh` as the program (it only logs what it was asked), and `scripts/captures/umber-trip.sh` runs the real Umber's own bench (`UMBER_BENCH`) on the
sent file under a second Xvfb, drops its export into the hand-off folder, and clicks **Bring it back** (about three minutes, the GPU, under the lock with a timeout).

GitHub runs two jobs on every push and pull request (`.github/workflows/test.yml`), on runners with
no GPU. **test** runs `cargo test --release -- --skip gpu_`. **gpu** installs Mesa's lavapipe (a
software Vulkan), runs the `gpu_` tests with `--test-threads=1`, then a small `BARRO_BENCH=5` run
under xvfb that has to start, sculpt and close with exit code 0. Nothing on CI is timed: a shared
runner's clock says nothing, so frame costs are still measured by hand below. How releases are built is in `docs/RELEASING.md`.

## The bench

```bash
cargo build --release
BARRO_BENCH=8 WGPU_BACKEND=vulkan xvfb-run -a -s "-screen 0 1600x1000x24" ./target/release/barro
```

It starts a sphere at that level (7 is 330 thousand triangles, 8 is 1.3 million, 9 is 5.2
million), sculpts five strokes through the real input path, then undoes them one by one and redoes them (how long the undo or redo itself takes on the UI thread, and what those frames cost), prints the median, p95 and worst of
the frame, brush and normals times (and, for the undo and redo frames, **window ms**: all the work the window's thread did that frame, which unlike the frame ms doesn't floor at about 32 under a hidden display) and how much went to the GPU, then closes. Check
`nvidia-smi` first: a game running beside it skews everything. Compare runs taken back to back.

The bench prints two **draw ms** lines. **Waited** is wall time: the window waits for the card
after each draw (only while benching, since waiting stalls the frame), so it swings with whatever
else the machine is doing (0.8 to 6 ms for the same look). **Card** is the card's own clock, from
timestamp queries around the render pass, and stays put when the machine is busy; read that one
for anything you add to the shader. Where the card or driver has no timestamp queries it says so
and the waited line is all there is. `BARRO_LOOK=<look>[+wire][+corner]` opens in a look (`studio`,
`terracotta`, `chavant`, `clay`, `ceramic`, `wax`, `zebra`, `silhouette`), so each can be benched
and captured; `BARRO_TOOL=<brush>` opens with that brush picked (`clay`, `"clay buildup"`), so each can be benched; `BARRO_SYM=<symmetry>` (`off`, `x`, `xyz`, `radial8`, `x+radial6z`, add `+local`) opens with that symmetry, so the bench and the captures cover it; `BARRO_AUTO=backface+cavity` (or `peaks`) opens with those auto-masks on, so the bench and the captures
cover them; `cargo test --release walk_timing -- --ignored --nocapture` times one Topological walk at a few radii (it skips the open-ground shortcut, so it's the worst case; `GEO_SERIAL=1` walks on the one thread, to compare); `cargo test --release walk_run_timing -- --ignored --nocapture` times a fast stroke's frame of dabs (13 a line, 0.4 of a radius apart, two lines for a mirror) walked a dab apiece and in the runs `geodesic::groups` makes, and the frame as `walks_ahead` walks it with the pool taking each walk whole or by pages; `cargo test --release walk_point_cost -- --ignored --nocapture` walks a stroke's frame of dabs in their runs on the one thread and gives the thread's own run time (read from `/proc`, so other work on a busy machine doesn't count against it) a point, with a checksum of the distances to show a change to the walk left them alone (or how little it moved them); `cargo test --release grab_timing -- --ignored --nocapture` times Grab's and Elastic grab's press on the same rough mesh at radius 0.3, Topological off and on (a press walked ahead, as the app does once the pointer has rested, costs what the press with it off does); `cargo test --release frame_timing -- --ignored --nocapture` times a frame of sixteen Draw dabs on a rough mesh with Topological off, walking as it goes and walked ahead (`FRAME_AMP`, `FRAME_FREQ` and `FRAME_RADIUS` set the roughness and the brush; try `FRAME_AMP=0.05 FRAME_FREQ=25`); `BARRO_AUTO=topological` benches the brushes with it on; `cargo test --release auto_mask_timing -- --ignored --nocapture` times a dab with each on a
bumpy mesh at `BARRO_BENCH`'s level. `BARRO_LEVEL=<n>` opens a plain window at that detail (the bench uses its own). `BARRO_SKIN=<a painted .glb>` lays that file's maps on the starting sphere (by longitude and latitude), so the painted look can be benched and captured at any size: `BARRO_SKIN=cube.glb BARRO_LOOK=painted BARRO_BENCH=8` against `BARRO_LOOK=studio` with the same skin, back to back (the skin goes over a slice a frame, so raise `BARRO_BENCH_WARM_UP` to 300). `BARRO_BENCH_PAINT=1` paints the bench's model all over in bands (Paint, task 152), so its colour buffer is drawn and the strokes' pages of it sent: run it against the same bench without, back to back.

`BARRO_DYNTOPO=<detail>` (add `+constant` for one edge length, `+keep` to only add detail, `+straight` to put new points in the middle of their edge instead of relaxing them) opens with dynamic topology on at that
detail, so the bench and the captures cover it. A stroke ends with a log line of its splits, collapses and the dab's radius and
edge. `cargo test --release dyntopo_timing -- --ignored --nocapture` times a dab of splits, of nothing to do and of collapses at
330 thousand and 1.3 million triangles, and `dyntopo_first_dab` the start of a stroke and its first dab against a later one (`PREPARE=1` gets the mesh ready first, as the window
does), `dyntopo_undo_timing` the frames an undo and redo of a big stroke take (`FRAMES=1` lists them), `tidy_open_timing` a worked
file put in order against as worked (open, a dab, a pick), and `dyntopo_stroke_timing` a whole Draw stroke with it off and at three details
(`BARRO_BENCH` sets the level). `DYNTOPO_SVG=<dir> cargo test --release dyntopo_svg -- --ignored` writes wireframes of the
triangles a stroke makes, for a look without a window. `dyntopo_relax_svg` (same variable) writes a front wireframe and a slice of how far the new points stand off the sphere, relaxed and straight. `scripts/captures/dyntopo.sh` is the capture (its first lines say how), and `dyntopo_hide.sh` the same with the right half hidden.

`BARRO_BENCH_LEVELS=<n>` (with `BARRO_BENCH`) first subdivides n times, steps down n levels and back up n, and
prints for each step what the worker took, what the window spent swapping the mesh in, and the window's
frame cost (its own thread's time, since under the hidden display frames never come faster than 32 ms) while the worker ran
and while the card was being sent the new level; the strokes then run on the top level. `BARRO_NO_STREAM=1`
sends the whole new level in the swap frame, as a topology swap used to. `cargo test --release multires_timing --
--ignored --nocapture` times the three steps without a window. Run it as `BARRO_BENCH=7 BARRO_BENCH_LEVELS=2` for
level 7 to 9, beside `BARRO_BENCH=9` for the same sphere with no levels.
`BARRO_BENCH=9 cargo test --release subdivided_pages_timing -- --ignored --nocapture` measures the same pair without a window and without the
shared card's noise: the picking pages' size, a ray, the normals under a brush's reach and a refit (the window's brush ms swings by far more than a
subdivided level's difference).

`BARRO_BENCH_BORDER=polish` (or `crease`) with `BARRO_BENCH=9 BARRO_BENCH_SETS=1` opens the face set border panel on set 3 and drags its Width slider, printing the window's own thread time per frame while the model was copied and the first preview laid, and while the preview followed the drag. `cargo test --release border_timing -- --ignored --nocapture` (with `BARRO_BENCH_SETS=1`) times the worker's side.

`BARRO_BENCH_PICTURE=<spec>` with `BARRO_PICTURE_TO=<folder>` and `BARRO_BENCH=<level>` asks for a picture as File > Save a picture would, and prints the seconds from the ask to the file and the window's frames meanwhile. `<spec>` is `raster:7680x4320`, `raster:3840x2160:transparent`, `traced:3840x2160:256` (samples a pixel) or `turntable:1280x720:48` (frames); `BARRO_BENCH_TRACE=1` adds a line a sample. `cargo test --release bvh_timing -- --ignored --nocapture` times the tree. `gpu_a_picture_drawn_in_tiles_is_the_picture_drawn_whole` and `gpu_the_ray_tracer_lights_a_sphere...` are the card's tests of both. `scripts/captures/picture.sh` is the capture (its first lines say how). The bench's sphere is cheap to trace; a card shared with other programs can slow a trace a lot at the start (watch `BARRO_BENCH_TRACE`).

`BARRO_BENCH_OPEN=<file>,<file>...` and `BARRO_BENCH_NEW=<level>,<level>...` (with `BARRO_BENCH`) first open each project and make
each new sphere, and print what the window's thread spent on the frames while a file was read, on the frame that swapped the
model in, and on the frames until the card had all of it (a slice a frame). `BARRO_NO_STREAM=1` sends it all in the swap
frame, as opening used to. `BARRO_WRITE_PROJECT=<file> BARRO_BENCH=9 cargo test --release write_a_sphere_project --
--ignored` writes a 5.2 million triangle project to open.

`BARRO_WALK_VERTS=<n>` fixes how many points a frame of a scrub may move (otherwise it is learned: what the frame has room for, which is its interval less the rest of its work and a quarter of it as a margin, and never less than 2 ms of normals and bounds' worth), to compare sizes in the bench. The frame's interval is read off the window's own frames (`src/frameclock.rs`), and the bench turns vsync off, so there the frames are only as long as their work: add `BARRO_BENCH_VSYNC=1` to keep vsync and see the scrub follow the display (165 Hz: a 50 stroke scrub at level 9 is about 80 frames, not 200), or `BARRO_FRAME_MS=16.7` to set the interval by hand and see what a 60 Hz window would be given (about 28 frames, the worst under 15 ms).

`BARRO_BENCH_HISTORY=<n>` (with `BARRO_BENCH`) first makes n Draw strokes through the stroke and history code, scrubs the History panel's way back to the start and forward to the end (frames while it walked, with and without the wait for the card, what undo and the normals cost the window, what was sent to the card), pins the model twice (straight after the scrub, when every page of points has moved, and after a second of rest, when the pages are already copied a few at a time as in the app; then the packing and the unpacking on the worker and the packed size) and times a History dab beside a Smooth dab of the same size on the same clay. `BARRO_BENCH=9 BARRO_BENCH_HISTORY=50` is the 50 strokes at level 9.

`BARRO_BENCH_OBJECTS=<n>` (with `BARRO_BENCH`) puts n objects in the scene, each a sphere at the bench's level, side by side, so `draw ms (card)` can be read with several (the strokes still sculpt the first). `BARRO_WRITE_SCENE=<file> BARRO_BENCH=<level> cargo test --release write_a_scene_project -- --ignored` writes a project of three objects to open in a capture; `scripts/captures/objects.sh` opens it and shows the Objects panel, ghosting, solo, lock and picking.

`BARRO_BENCH_LAYERS=<frames>` (with `BARRO_BENCH`) makes three sculpt layers first (one reaching every point, one the upper half, one a cap), lets the points follow,
drags the first layer's strength from 0 to 200 per cent over that many frames and lets go, and says how long the card took to have the offsets, what the
window's frames cost once it had them, what they cost while the points went into the mesh, and what a layer weighs; the bench strokes then land on the top
layer, so the brush ms are the brush with three layers in the model. `BARRO_BENCH_LAYERS_LEVELS=1` (with the two above) swaps the drag for a run of
steps with the layers on: subdivide, down, up, remesh, four undos, decimate, undo; after each it says how many layers the model has, how far the points are from base plus
layers and what the first layer's offsets add up to, so a step that lost or changed a layer shows (try `BARRO_BENCH=6`). With `BARRO_BENCH_SAVE=1` the saved file's sculpt layers
are compared with the mesh's, exactly, beside the points. `scripts/captures/layers.sh` shows the panel, a layer at 0, 50, 100 and 200 per cent and a drag.

`BARRO_REFS=front:<png or jpg>,side:<file>:0.4,top:<file>` (the optional last number is the opacity; `BARRO_REFS_SNAP=front|side|top` also turns the camera to look along that plane) opens with those reference pictures laid, once the first frames have gone by, so `draw ms (card)` can be read with pictures on the view (add `BARRO_BENCH_WARM_UP=200` so they are in before the strokes begin) and `scripts/captures/refs.sh` shows the pinboard, a picture looked at large, the front and side references behind a starter figure and the fade as the camera turns (`VIDEO=1` also records it). `cargo test --release refpics` covers the fade, which end a picture shows from, the planes, reading PNG and JPEG, the EXIF turn, and the settings and linked files; `reference_pictures_come_back` in `io/barro.rs` the `rpic` chunk and version 8.

`BARRO_BENCH_PLACE=1` (with `BARRO_BENCH`) moves, turns and scales the sphere (1.3 times, a quarter turn about Y and a bit about X, off to one side) and frames it, so its brush times can be set back to back beside an identity's: the brushes work in the object's own space, so they should match. `BARRO_BENCH_POSE=<frames>` (with `BARRO_BENCH`; `BARRO_BENCH_POSE_ALL=1` leaves nothing masked, so every point moves) masks the lower part of the sphere, takes hold of the free clay as a gizmo drag does (what it cost), turns it a little more each frame through the real frame (the card poses the clay itself: the window's median, p95 and worst, and the card's own clock), lets go, and prints the frames the mesh took the pose over. `cargo test --release gpu_a_pose` draws a pose from the card against the same pose in the mesh. `cargo test --release pose` and `gizmo` cover the maths without a window.

`BARRO_BENCH_PLACE=1` (with `BARRO_BENCH`) moves, turns and scales the sphere (1.3 times, a quarter turn about Y and a bit about X, off to one side) and frames it, so its brush times can be set back to back beside an identity's: the brushes work in the object's own space, so they should match. `BARRO_BENCH_SKEL=<frames>` (with `BARRO_BENCH=3`, so the sphere it starts from is small; `BARRO_BENCH_SKEL_LEVELS=<n>`, 3 by default) swaps in the starter man, subdivides him n times, puts the person's skeleton in, times the skin on the worker, then drags both shoulders by the bones for that many frames and lets go and says the same numbers as the pose bench, then does the Rest pose. `cargo test --release skin_timing -- --ignored --nocapture` times the skin alone (no window) on a rod of 2.6 million points and on the starter man, through the air, along the surface and smoothed; `cargo test --release chest_report -- --ignored --nocapture` says how much of the arm the chest follows for a few settings. `BARRO_BENCH_SKEL_BLEND=linear|dual`, `BARRO_BENCH_SKEL_GEO=0|1` and `BARRO_BENCH_SKEL_SMOOTH=<rounds>` pick how that skeleton is blended and skinned (dual quaternions, along the surface and two rounds of smoothing are the defaults), so one run each gives the numbers beside each other. `BARRO_BLEND`, `BARRO_SKIN_GEO`, `BARRO_SKIN_SMOOTH`, `BARRO_SKIN_BLEND=<share>` do the same for a window (with `BARRO_RIG`), `BARRO_NOSETS=1` takes the figure's face sets away, `BARRO_WEIGHTS=1` opens the weight view with the brush on the lit joint's bone, `BARRO_NAMES=1` writes the joints' names, and `BARRO_JOINT_LOG=1` says on stderr where each joint is on the screen (`scripts/captures/skinning.sh` uses it to drag one). `BARRO_BENCH_SKEL_RIGIT=1` (with `BARRO_BENCH_SKEL`, and `BARRO_BENCH_SKEL_LEVELS=2` for the 2.7 million point man) rigs him with **Rig it** instead of `human_rig` and drags the left hand by two-bone IK instead of turning a ring: it says how long reading the shape and placing the joints took on the window, the skin on its worker, and the drag's frames beside the ring's. `BARRO_RIGIT=1` (with `BARRO_FIGURE`) presses Rig it for a capture, `BARRO_RIGBONES=1` shows the bones, `BARRO_RIGPOSE=Sit` lays that library pose (`scripts/captures/rigit.sh`, `riggrab.sh`). `scripts/blender_check_rig.py` opens a rigged `.glb` in Blender in the background and checks the bones, the weights and that turning a bone moves the clay (`cargo test --release write_rigged_files -- --ignored` writes the starters' to `target/rigs/`; then `blender --background --python scripts/blender_check_rig.py -- target/rigs/male.glb out.png`). `BARRO_FIGURE=male` (any starter's name) opens on a starter figure, `BARRO_RIG=1` (with `BARRO_RIG_SELECT=<joint>`) puts the skeleton in it, `BARRO_GIZMO=bones` (or `bend`, `twist`) opens in that Pose style, and `BARRO_POSE_DEMO=<bend|twist|bones<joint>>:<x|y|z>:<degrees>:<frames>` poses by itself on the real path (with `BARRO_MASK_FREE=x>0.72` leaving only that part free): `scripts/captures/posing.sh` has the runs. `BARRO_BENCH_POSE=<frames>` (with `BARRO_BENCH`; `BARRO_BENCH_POSE_ALL=1` leaves nothing masked, so every point moves) masks the lower part of the sphere, takes hold of the free clay as a gizmo drag does (what it cost), turns it a little more each frame through the real frame (the card poses the clay itself: the window's median, p95 and worst, and the card's own clock), lets go, and prints the frames the mesh took the pose over. `BARRO_BENCH_POSE_FRAMES=1` also lists every frame the mesh took the pose over, the milliseconds the pose's slice took in each, and in each the milliseconds the window waited for the card, the megabytes sent and the finish; a line says the frames' median, p95 and worst without the wait for the card, which only the bench puts there (the numbers to read when the machine is shared). `scripts/captures/folders.sh` and `merge.sh` show the Objects panel's mirror, Ctrl and Shift picks, folders and merge (the scene is made with `BARRO_WRITE_SCENE_ARM=1`, see the scripts). `cargo test --release gpu_a_pose` draws a pose from the card against the same pose in the mesh. `cargo test --release pose` and `gizmo` cover the maths without a window.

`BARRO_BENCH_REMESH=<size>,<size>,...` (with `BARRO_BENCH`) first remeshes the sphere at each voxel size, undoing each so every
one starts from the same model, and prints for each what the worker took, the triangles it made, what the window spent
swapping the mesh in, and the window's frame cost while the worker ran and while the card was sent the new mesh. `cargo test
--release remesh_timing -- --ignored --nocapture` times the remesh alone (no window) on a bumpy sphere at `BARRO_BENCH`'s
level at four voxel sizes, on a closed bumpy sphere and on the same with five holes in it, with the nearest-normal sign
beside the winding number's (`BARRO_REMESH_SIGN=local` does the first in the app, for captures that compare). `BARRO_REMESH_SHARP=1` starts with Keep sharp edges ticked, for the same. `scripts/captures/remesh-holes.sh`
opens an OBJ with holes and remeshes it `scripts/captures/remesh.sh` shows the size grid on the clay, a remesh at two sizes and the mask
carried.

The decimate and remesh benches are also the check on every whole-mesh swap (`BarroApp::install_mesh`, `Renderer::pump_stream`): the line
"sent to the card over N frames" gives the window thread's cost of the swap frame and the frames after it, and its worst is what a hitch
would show as (the bench waits for the card after each draw, so a level 9 frame costs 5 to 9 ms in it by itself). `BARRO_BENCH=9
BARRO_BENCH_DECIMATE=10 BARRO_BENCH_FAST_ONLY=1 BARRO_BENCH_FAST_STROKES=1` is the quick form (the strokes after it are cut to one), and
`BARRO_BENCH_REMESH=0.004` the same for a remesh to about 1.4 million triangles.

`BARRO_BENCH_REBAKE=1` (with `BARRO_BENCH_REMESH` and a painted model, `BARRO_SKIN=<a painted .glb> BARRO_LOOK=painted`) answers the painting question with **Keep the painting**, so the remesh bakes the old maps onto the new triangles (`rebake.rs`) and the worker's time and the frames meanwhile are the re-bake's too; it says whether the model is painted before and after. Without it the painting is dropped. `BARRO_SMOOTH=<degrees>` opens with that smooth angle (180 is off), for before and after captures of what auto-smooth does to a hard edge (`smooth.rs`).

`BARRO_BENCH_LEVELS=1` with a painted model (`BARRO_SKIN=<a painted .glb> BARRO_LOOK=painted`) says `painted` on each step's line when the painting came through; a level step carries it by default (`skincarry.rs`), and `BARRO_LEVELS_REBAKE=1` forces the re-bake instead, to set the two beside each other. `scripts/captures/painted-steps.sh` (its first lines say how to run it) subdivides and steps down a painted sphere and splits a face set off it, with a shot at each step and the painting question.

`BARRO_FIGURE=<name>` (`male`, `female`, `malestylised`, `femalestylised`, `child`, `head`, `hand`, `dog`, `cat`, `bird`) opens on that starter figure at its real size (millimetres, so a man is 1800 across), for the captures; `scripts/captures/starters.sh` takes its front and three-quarter shots. The starters' files are checked by `cargo test --release starter` (closed, facing out, the same on both sides, real heights, the print check, a level and a remesh on one); `scripts/starters/make.sh` rebuilds them from Blender's bundle.

`BARRO_SHAPE=<name>` (`sphere`, `rounded cube`, `capsule`, `cylinder`, `torus`, `plane`, `eye`, `cornea`) opens with that shape live, popover and all, for
the captures (`scripts/captures/primitives.sh`). `cargo test --release primitives` checks the shapes without a window: each closed one
is one skin (every edge shared by two triangles running opposite ways) wound outwards, the triangle count says what comes out, a
rounded cube fills its size and goes from a box to a sphere, a capsule's points stay at its radius from its axis, the volumes are what the
formulas give (within the cut corners), and the triangles stay near the target size with most points having six neighbours. The eye is checked
to be closed whatever its iris, pupil and dish, to have its three face sets as three rings (each border one loop of points all the same angle from the front,
the pupil never touching the sclera), to follow its iris and pupil angles, to dish the iris from the ball's curve through flat to hollow, to have no pole
(no point with more than eight neighbours), and the cornea to be a closed ball or an open cap with one edge at its angle.
`BARRO_SHAPE=<name>` (`sphere`, `rounded cube`, `capsule`, `cylinder`, `torus`, `plane`, `blobs`) opens with that shape live, popover and all, for
the captures (`scripts/captures/primitives.sh`). `cargo test --release primitives` checks the shapes without a window: each closed one
is one skin (every edge shared by two triangles running opposite ways) wound outwards, the triangle count says what comes out, a
rounded cube fills its size and goes from a box to a sphere, a capsule's points stay at its radius from its axis, the volumes are what the
formulas give (within the cut corners), and the triangles stay near the target size with most points having six neighbours.
`cargo test --release blobs` checks the Blobs shape without a window: two balls with no blend come to the volume of their union (within 3 per cent, apart, overlapping and nearly one),
a blend fills the neck between two balls that a plain union leaves open, a capsule has its length and radius, the default blob and odd ones (a tiny ball, balls
on one another, balls on the lattice) are closed skins facing out, and the points lie on the surface. `cargo test --release blobs_timing -- --ignored --nocapture`
times the build at detail 56, 96 and 160.

`cargo test --release lids` checks fitting lids to an eye without a window (`src/lids.rs`): a unit sphere head with an Eye pushed half into it leaves no point nearer the
eye's centre than its radius plus the clearance (the mesh's facets sag a few thousandths of the radius inside it), nothing beyond the reach moved, no triangle folded, every moved point
moved outwards; the ball and the eye's mesh agree on where the lids go; masked points stay put and half-masked ones go half way; the lift is level, never steps and never lowers a point;
and (`history::tests`, `a_lid_fit_is_one_step...`) the per-point step undoes to the exact points and redoes to the fitted ones. The panel, the worker and the laying (`src/app/lids.rs`) need
a window: open a head and an eye as two objects, right-click the eye's row in the Objects panel, **Fit the lids of ... to this eye...**.

`BARRO_BENCH_DECIMATE=<per cent>,<per cent>,...` (with `BARRO_BENCH`) does the same for decimate: it thins the sphere to each share,
undoing each, and prints the worker's time, the triangles left, the swap on the window and the frame cost while it worked and while
the card was sent the mesh. `BARRO_BENCH=9 cargo test --release decimate_timing -- --ignored --nocapture` times it alone (no window)
on a sculpted sphere (bumps and two flat cuts, so it has fine detail and sharp rims) at 10 and 1 per cent, with sharp edges kept and
as a plain quadric, and measures how far the result strays: the largest and the average distance from the new mesh's points, edge
middles and triangle centres to the old surface, and from the old mesh's points to the new one (`DECIMATE_WORST=1` also says where
the worst is). `DECIMATE_OUT=<dir> BARRO_BENCH=8 cargo test --release decimate_models -- --ignored` writes the model and its copies as
OBJs; `scripts/captures/decimate.sh <obj>` opens one and shoots it solid and in wireframe (`MENU=1` shoots the **Remesh** menu instead).

`BARRO_BENCH_CUT="trim,lasso,flat;trim,line;split,lasso,flat"` (with `BARRO_BENCH`) makes each cut through the middle of the sphere (the words are `BARRO_CUT`'s: trim, slice, split; lasso, line, box; open, flat, even; outside), undoing each, and says the worker's time, the triangles cut and capped, the window's swap and its frames while the worker ran and while the card was sent the result. `BARRO_BENCH=9 cargo test --release cut_timing -- --ignored --nocapture` times the cut alone (no window). `BARRO_BENCH=9 cargo test --release silhouette_rings -- --ignored --nocapture` cuts only what shows with a line and a lasso over the sphere's silhouette and says the rings capped (85 and 102 before `cutspecks.rs`, one each after). `scripts/captures/cut.sh` (its first lines say how; `BARRO_TOOL=cut BARRO_CUT=...`) draws a lasso or a line and shoots the result solid and in wireframe.

`BARRO_BENCH_BOOL="subtract;join;blend:subtract:0.03;blend:subtract:0.1"` (with `BARRO_BENCH`) copies the sphere, moves the copy a little so the two overlap, and does each boolean on the pair (`join`, `subtract`, `intersect`; `blend:<word>:<radius>` is a smooth blend, the radius a fraction of the first's width), undoing each, and says the worker's time, the triangles and crossing pairs, the window's swap and its frames while the worker ran and while the card was sent the result. `cargo test --release boolean_timing -- --ignored --nocapture` times the exact path alone at levels 6 to 8 (no window), and `blend_timing` (with `RUST_LOG=barro=debug` for each stage) the blend at 0, half a voxel, two, eight, sixteen and thirty-two voxels wide (the bench line says the voxel and the blend's width in voxels); `many_placements` drops boxes and balls on one another, lined up and not, and checks every result is closed and the volumes add up.

The machine is shared, so one run is a guess. `BARRO_BENCH_RUNS=5` sculpts a fresh sphere five
times in one go; the usual lines then pool every frame, and a spread below them gives, for each
number, the min, median, p95 and worst of the runs' medians and again of their p95s. Quote the
spread, not the best run. Use at least five runs for the p95 column to mean anything.

`cargo test --release a_save_is` runs the save's copy through a few thousand random frames with no window (strokes, an undo landing before the save is taken, pages topped up, three layers, saves compared a few frames later with the model as it was when each was taken); `cargo test --release save_stress -- --ignored` is the long version (3000 seeds).

`BARRO_BENCH_SAVE=1` runs the bench with autosave on (off by default, since a save worker running
beside the strokes moves the brush times and would break comparisons with older runs). Autosave
is quick (every 0.05 s of idle, 0.2 s at most) and writes to a scratch recovery folder that's
removed at the end, never yours. It adds **save ms (window)**: what the window's thread spent on
saving each frame (taking the mesh, collecting finished jobs). When the strokes end and the last
autosave lands, the bench reads that file back and compares every point, triangle and mask value
with the mesh, run by run. A mismatch (or no autosave happening at all) prints `THE SAVED FILE
IS WRONG` and exits 1. That's what checks the dirty-page hook in `app.rs` (the `note` calls after
`dirty.finish`) in the real frame loop: leave one out and it fails.

After the five wavy strokes the bench plays **fast zigzags**: three strokes of 40 frames, each
frame a whole leg across the sphere in 16 pen samples, every one a pointer move plus a pen reading
with its own pressure (the readings go into the same queue the pen thread fills). They report
their own `brush ms`, `normals ms` and `frame ms` under **fast zigzags**, and `fast brush ms` in
the spread. `BARRO_BENCH_FAST_ONLY=1` skips the wavy strokes, `BARRO_BENCH_FAST_STROKES=<n>`
changes how many zigzags, `BARRO_BENCH_LEG_FRAMES=<n>` makes a leg take n frames,
`BARRO_BENCH_HOVER=<frames>` rests the pointer that many frames over each wavy stroke's first point before pressing, as a hand does (the app walks a Grab's Topological reach once the pointer has rested a few hundredths of a second, so `BARRO_BENCH_HOVER=4` with `BARRO_TOOL=grab BARRO_AUTO=topological` shows a press that finds it walked; 0 presses the frame it arrives, which walks in the press),
`BARRO_BENCH_WARM_UP=<frames>` waits longer before the first stroke and `BARRO_BENCH_KEEP=1`
leaves the window open at the end. `scripts/captures/pen-zigzag.sh` uses them to record the
zigzag and take a still (its first lines say how to run it).

The overall `brush ms` is the strokes' alone: the undo and redo frames (and the rests round them) report
their own `brush ms` under **undo and redo**, so the median compares across runs. The pen settings start plain
under a bench; `BARRO_STABILISER=<0..1>`, `BARRO_TILT=1` and `BARRO_PEN_STRENGTH=<soft|firm|...>`, `BARRO_PEN_SIZE=<soft|firm|...>` set the
stabiliser, tilt and a pressure-size curve for a bench or a capture without saving them, and `BARRO_PEN_DEMO=1` (a pretend pen that sweeps its pressure and lean, for captures of the pen check) and `BARRO_PEN_OPEN=1`
opens the **Pen** popover at start.

Under Xvfb frames never come faster than about 32 ms (that's the hidden display's presenting),
so read the brush and normals times there, not the frame rate.

`BARRO_BENCH_EXTRACT=<thickness>,<thickness>,...` (with `BARRO_BENCH`) masks a quarter of the sphere, opens the extract panel and says what it cost: the copy of the model and the first preview from opening, then a drag of the thickness from the first number to the last in 240 frames (how many previews were built, their worker times, and the window's own thread time per frame while it followed), then **Make it** (the time to the new object, and the window's frames while it went in and was sent to the card). It prints each stretch's window ms twice: the whole frame, and the frame without the wait for the card (the bench times each draw, which makes the window wait for the card to finish it; on a card that has slowed itself down for being idle, 255 MHz against 2595, a draw of 0.7 ms takes 6 to 10, so the whole frame is the card's clock more than the window's). It then draws the view afresh a few frames running with the model alone and with the preview over it (**the card's time for the view**: compare the two in one run, since each moves with the card's clock), then undoes and redoes the **Make it** and says how many objects there are after each (one, then two: the shell is one undo step). The thicknesses are shares of the radius (`0.02,0.12`). `scripts/captures/extract-undo.sh` shoots the same undo and redo. `BARRO_BENCH=9 cargo test --release extract_timing -- --ignored --nocapture` times the shell alone, no window, at three settings. `scripts/captures/extract.sh` masks a band, opens the panel and shoots the preview at two thicknesses, the made shell and its rim in wireframe.

The cut's bench (`BARRO_BENCH_CUT=<variants>`, words as `BARRO_CUT` has them) takes `visible` (only what shows) and `capopen`: `BARRO_BENCH=9 BARRO_BENCH_CUT="trim,lasso,even;trim,lasso,even,visible"` cuts the 5.2 million triangle sphere through the middle both ways and says the worker's time and the window's worst frame for each. `scripts/captures/cut-open.sh` (an OBJ of a cloth or a bowl as its argument) cuts an open surface with a line, `scripts/captures/cut-visible.sh` trims a sphere on the visible surface and shows the back. `BARRO_CAP_FLAT=1` puts a cap's inner points on the ring's plane, as caps were before they followed a bent ring, for a before and after capture.

## Recipes

`barro --recipe <file>` (or `BARRO_RECIPE=<file>`) plays a file of steps through the real input path and exits (`docs/RECIPES.md`). The parsing is unit-tested (`cargo test recipe`);
playing needs a window and the card, so run the example on the hidden display and read the line it prints for each step:

```bash
BIN=target/release/barro OUT=target/recipes scripts/capture.sh scripts/captures/recipe.sh --recipe scripts/recipes/example.json
```

It exits with Barro's own code: 0 when every step is done, 1 at the first that fails (its number, kind and why are in `$OUT/barro.log`), 2 for a recipe that can't be read.

## Captures

Every screenshot, recording and scripted click runs on a hidden X display, never on the desktop
someone is working at.

```bash
cargo build
scripts/capture.sh scripts/captures/start.sh
```

`capture.sh` starts Xvfb at 1600 x 1000 and runs the steps file with `move`, `click`, `drag`,
`key`, `pause`, `shot NAME` and `record NAME` / `stop_record`. Output goes to `target/captures/`
(or `$OUT`). The log's `GPU:` line should name the real card; llvmpipe or lavapipe means it
didn't use the GPU. Use `BIN=target/release/barro` for anything that has to keep up with the
pointer.

`scripts/captures/files-save-thumb.sh` (`VARIANT=1|2|3`, give it a `.barro`) sculpts and saves from the File menu, so the project gets its picture; `scripts/captures/files-recent.sh` opens **File > Open recent** over a config folder holding a `recent.json` (set `BARRO_CONFIG_DIR`, and `XDG_CACHE_HOME` to a temporary folder so the save's desktop thumbnail stays out of the real cache). `cargo test --release gpu_a_thumbnail` draws one on the card.

`scripts/captures/snake.sh` pulls three tendrils with Snake hook (`BARRO_TOOL=snake-hook`, with `BARRO_DYNTOPO=40` to give it points to stretch; `BARRO_TOOL=elastic-grab` runs the same pulls with Elastic grab). `scripts/captures/falloff.sh` and `scripts/captures/tips.sh` draw the same strokes with each falloff (`BARRO_FALLOFF=<smooth|hard|sphere|linear|sharp|flat>`, with `BARRO_ROUND`, `BARRO_ROUGH` and `BARRO_EDGE` from 0 to 1) and tip (`BARRO_TIP=<name or PNG path>`, `BARRO_TIP_SPIN=view`); their first lines have the loop to run.
Stitches, seams and fabric folds (`src/stitch_tests.rs`, no card or window): `cargo test stitch_tests` checks that each new tip peaks where it should and is nothing at its rim, that a tip laid every two radii along a straight stroke on a flat sheet comes out as separate bumps that distance apart (one to a dab, between them the sheet as it was; the same stroke at the usual gap is one line), that each stitch follows a slanting stroke (and does not with **Stay square to the view**), that the Walker keeps a mark's spacing round a bend and across frames, that a Seam stroke leaves a groove below the sheet with a lip either side (and a piped ridge with Alt, which undoes cleanly), and `cargo test brushshape` that the spacing round trips through `brush-shapes.json`. To look at it in the window: `BARRO_TIP=running-stitch` (spaced as it is picked) or `BARRO_TIP=beads BARRO_TIP_GAP=1.5`, Draw along a sheet or a sphere; Seam from the Carve group.
Fabric tips along a stroke (`src/tipcheck_tests.rs`, task 160, no card or window): `cargo test --release tipcheck` lays real Draw strokes of Seam, Folds and Pleats on a flat sheet and reads the height across them at thirty-seven places along the middle: a seam is two level lips with a bare channel between (the channel's height under 3% of the lips' at every place, the lips within 2% of each other, under 3% change along the stroke), folds are three broad soft ridges with no step bigger than a tenth of the highest between samples and the middle one the fullest, pleats are three crests two thirds of a radius apart that each rise over at least twice the run they drop in, and the same holds round an arc of five radii at four angles; three passes stand three times as high and keep the same crests; a line tip lays nothing until the stroke has a heading (a stitch is laid at once). `TIPS_CHECK_LABEL=<name> [TIPS_CHECK_LEVEL=<icosphere level> TIPS_CHECK_R=<radius> TIPS_CHECK_HAND=1] cargo test --release tips_check -- --ignored` writes `target/tips-check/<name>-<tip>.png` for each of the three and Running stitch: a stroke bent over a ball, one pass shaded from the side (as how it differs from the bare ball) and as a height map, then three passes the same (`TIPS_CHECK_HAND=1` is the pen's own path, chords with a little wobble, as a mouse sends it). Open the PNGs to judge a tip's look without a window.
The tip library and the Stamp brush: `cargo test --release tips` (forty-nine tips made in code each have something in them and are nothing at their rim, the fur ones taper to points with a crease between their lobes, found by name and by word, favourites, groups, your own kept, renamed and taken away, a picture read from a 16-bit PNG, an EXR and a TIFF), `cargo test --release vdm` (a stamp's bytes and an EXR round trip, a stamp cut from a bump keeps the bump and not the ground, a flat patch keeps nothing) and `cargo test --release stamp` (a stamp lifts the clay by its height at the brush's size and leaves the rest, Alt presses in, a horn leans the way it is turned, a mirrored copy is the mirror image, the mask stops it and a half mask halves it, a stamp laid again replaces the last, undo, and a horn cut from the model stamps back the same height and lean elsewhere). `BARRO_SHEET=<png> cargo test --release contact_sheet -- --ignored` draws every tip and stamp made in code on one sheet. `BARRO_STAMP=<name>` (`"curled horn"`) picks the stamp the Stamp brush lays, and `BARRO_BENCH_REACH=<points>` keeps the bench's wavy strokes within that far of where they press (0 is a press and no more, which for the Stamp brush is a stamp dab; 60 drags it out to the ring's size; 400 to the size of the whole ball, laid over frames: read the **window ms** line for the worst frame, and `BARRO_DYNTOPO=40` with it for a stamp that splits its footprint first): `BARRO_TOOL=stamp BARRO_STAMP="curled horn" BARRO_BENCH=9 BARRO_BENCH_REACH=0 BARRO_BENCH_FAST_STROKES=0`, read the "stroke start" line. `scripts/captures/tips-textures.sh` picks eight tips in the panel (searching by name) and dabs each on the sphere, `scripts/captures/stamps.sh` lays a horn by dragging out, cuts it from the model and stamps it again bigger and turned, and `scripts/captures/dragrect.sh` records the drag and `scripts/captures/stamp-dyntopo.sh` lays a spike on coarse clay (run it with and without `BARRO_DYNTOPO`) (all with `BARRO_LEVEL=8 BARRO_SYM=off BARRO_LOOK=clay`; the clicks are at the panel's places in a 1600 x 1000 window).

`scripts/captures/grab.sh` pulls horns with Grab (`BARRO_TOOL=grab`), several from near the mirror line, where Grab once tore. `scripts/captures/carve.sh` runs the same strokes through Dam standard or Crease (`BARRO_TOOL="dam standard"`, `BARRO_TOOL=crease`).

`scripts/captures/levels.sh` (with `BARRO_LEVEL=5`) subdivides three times, scribbles on the top level, steps down level by level,
changes the lowest, and steps back up, with a shot at each stop and a video of the walk.

`scripts/captures/planar.sh` raises a field of lumps with Draw, then sweeps the brush named by `TOOLKEY` (`6` Flatten, `r` Scrape, `p` Polish, `5` Smooth; `PASSES=<n>` sweeps) across them; `scripts/captures/polish.sh` cuts a Crease line and sweeps Polish or Smooth along it. `BARRO_TOOL` and `BARRO_LOCK_PLANE=1` open with a brush picked and Scrape's plane locked.
`scripts/captures/camera.sh` (give it an OBJ; `BARRO_SYM=off` keeps the mirror plane out) shows one model through each lens and the axis gizmo after each click; `scripts/captures/camera-video.sh` records a gizmo swing, a saved view recalled and holding A while turning. Their menu and gizmo positions are for 1600 x 1000.
`scripts/captures/layout.sh` (its first lines say how to run it) shows the panels as they dock and the quick menu open, flicked and picked, for a size, a scale (`BARRO_SCALE=1.5 SCALE=1.5`, the same number twice since the clicks are in pixels) and a hand (`BARRO_HAND=left`); `scripts/captures/quick-flick.sh` records a stroke, an Undo flicked and a Clay flicked. Hold keys with `xdotool keydown` only after `xdotool windowfocus --sync "$WIN"`, since no window manager runs. The pen's barrel button can't be pressed on a hidden display, so the key (`) stands in for it; the state machine is in `radial.rs`'s tests.
`scripts/captures/corner.sh` pulls horns, goes close up, turns to a side and takes the corner layout with the updater's question up (its first lines say how to run it). `BARRO_LOOK=studio+corner` with `BARRO_BENCH` draws the corner silhouette too: the bench adds a `corner ms (card)` line (the corner's own draws, and how many frames drew it) and the `draw ms (card)` line then counts both passes in a frame that drew the two.
`scripts/captures/mask.sh` shows the mask: Ctrl+drag paints it, then a Draw stroke crosses it.
`scripts/captures/ring.sh` raises a few lumps, then rests the pointer on one with each mode of the ring (build, Alt, Shift, Ctrl, Ctrl+Alt) and Clay buildup's square, mid stroke too; `BARRO_SYM=x` adds the copies, `RECORD=1` records the ring following the pointer.
`scripts/captures/hide.sh` shows hiding: a box and a lasso with H held, hide masked and unmasked, show all. `BARRO_BENCH_HIDE=1` (with `BARRO_BENCH`) hides the +X half of the model first, so the card's draw time (`draw ms (card)`) can be set beside the same run with nothing hidden; run both back to back, since the card is shared.
`scripts/captures/setborder.sh` (its first lines say how to run it) paints a wobbly stripe as a face set, then polishes and creases its border from the Masking menu with the panel up (shots of each, Cancel, Apply and the undo), and draws a Draw stroke across the border with the **Face set border** auto-mask off and on; `BARRO_BENCH_SETS=1 cargo test --release border_timing -- --ignored --nocapture` times finding a set's border and each tick of the live preview on 5.2 million triangles.
`scripts/captures/facesets.sh` paints face sets with the Face set brush (`BARRO_TOOL="face set"`), then isolates one, masks by one and splits one off, with a shot of each; `BARRO_BENCH_SETS=1` (with `BARRO_BENCH`) puts the model in eight sets first, so the draw and brush times can be set beside the same run with none (the sets cost the card nothing extra: they ride in a spare byte of each point). `cargo test --release set_timing -- --ignored --nocapture` times each whole-model set operation on 5.2 million triangles.
`BARRO_BENCH_SKEL_JOINTS=1` (with `BARRO_BENCH_SKEL`) ends the skeleton bench with a ball joint at every limb joint and the neck of the rig, on the worker, and says the time and the window's frames meanwhile (`BARRO_BENCH=3 BARRO_BENCH_SKEL=20 BARRO_BENCH_SKEL_LEVELS=2 BARRO_BENCH_SKEL_JOINTS=1`: the 2.7 million point starter man, nine 40 mm joints in a man 1800 across: 10 objects out, 11.9 s on the worker, the window's worst frame 17.6 ms, median 0.47; task 118: the parked objects now come over one a frame and share a frame's slice of bytes (`scene_upkeep`), so nine at once no longer land together: worst 15.4 to 16.7 ms against 20.9 to 27.2 before, run back to back on a machine with a load of 20 to 25. A frame that redraws with ten objects in the view waits about 5.5 ms for the card on its own, so the floor of any frame there is about 6 to 7 ms). Undo of a weight brush stroke and the Rest pose after mixed linear and dual quaternion poses are `cargo test --release a_weight_stroke rest_pose`.
`BARRO_BENCH_CURVE=tube200,lathe64` (with `BARRO_BENCH`) draws a tube of 200 points (a spiral round the sphere, each point with a radius of its own) and a lathe of 64 segments (a vase), and says for each what the first preview cost, then drags a point round for 240 frames (each build's worker time and the window's own thread time per frame while the preview followed it), then **Make it clay** (the time to the new object and the window's frames while it went in), then presses Undo and says whether the curve came back in hand with all its points and the clay as it was, Undo again and whether the curve lost its last point (the points are in the scene's one timeline, so the next Undo walks back through them), Redo and whether the point came back, and Redo once more and whether it went back to being clay (`BARRO_BENCH_CURVE_WITH=join`, `cut` or `trim` makes each with the clay in hand, so the one Undo takes the boolean back too); `cargo test --release curve_timing -- --ignored --nocapture` times the builds alone, without a window. `cargo test --release journal` runs the one timeline's marks without a window (a setting held down is one step, curve changes among strokes and picks, the view each mark brings back, new work dropping the redo). `scripts/captures/tube.sh` and `scripts/captures/lathe.sh` draw on the sphere and drag points (`RECORD=1` records the drag).
`cargo test --release timing -- --ignored --nocapture` times each mask operation on a 5.2 million
triangle sphere (`BARRO_BENCH=8` for a smaller one).

`scripts/mock-release.py` pretends to be GitHub with one release (`--rate` MB a second so the
progress bar stays up, `--bad-sum` for a wrong checksum). `scripts/captures/update.sh` and
`update-restart.sh` run against it; their first lines say how. `BARRO_UPDATE_URL` points the
check at it and `BARRO_UPDATE_TARGET` names a file to replace instead of the running program,
so a capture never swaps in the real one. `BARRO_NAV` (capture.sh sets `barro`, so the first-run choice of how to move about doesn't sit over a capture; `BARRO_NAV=` empty leaves it, to capture that choice; a seeded `keys.json` in `BARRO_CONFIG_DIR` shows bound keys and pen buttons), `BARRO_CONFIG_DIR` (capture.sh sets it) keeps the
once-a-day stamp and your answer away from the real settings.

`BARRO_PRINT=<unit>+<figures>` (`mm`, `cm`, `m`, `in`; `mini28`, `mini32`, `coin`, `hand`; `noreadout`) opens in that unit with those scale figures beside the model. `PRINT_SAMPLES=<dir> cargo test --release print_samples -- --ignored` writes sample 3MF, STL and OBJ files (two objects, face sets, inches, z up, thinned) for a validator to open: `pip install lib3mf` in a venv and read them with `QueryReader("3mf")` in strict mode. `cargo test --release print_timing -- --ignored --nocapture` times a 1.3 million triangle export.

Quad retopology (`retopo.rs`) is tested without a window or a card: `cargo test retopo` builds a ball, a cube and a torus (and a ball with face sets, a hemisphere, a masked
and part-hidden ball) and checks each result is one closed manifold skin (every edge once each way, every point one fan, the Euler number of the model, wound outwards), the
quad share (over 90% on the ball), that the count lands near the target, the share of points with four neighbours, that the surface stays within 0.35 of an edge of the
model, the cube's corners and the twelve chains along its edges, that a face set's border is a loop of edges (every border point has two border edges, each within a tenth of a
quad of the model's own border, no quad across it), density by face set and by mask (twice as many across is about four times the faces), an open model's rim, the pairing
reading back as quads and loose triangles, and cancelling (before it starts and half way). Each test prints its numbers with `--nocapture`.
The face sets of an eye (task 166, `retopo_eye_tests.rs`: `cargo test --release retopo_eye -- --nocapture`) are tested on the Eye shape built by the code the app uses (iris 35, pupil 14
degrees, sets 1, 2 and 3), at about 15 thousand triangles (the shape's own mesh, and the shape made clay the way the app's Remesh does, at 15 and 30 thousand, so the borders step by
a voxel or two) and remade as 2000 quads with the defaults: the result's borders are two closed loops (every point two border edges), the iris's about 46 edges and the pupil's 16 or
more, each point within 0.3 of an edge of the model's own border and of its circle and the loop no more than 1.12 times the circle's length (a zigzag is half as long again), no pupil
triangle sharing a point with a sclera one, no quad across a border, 90 per cent quads or more. Pupils of 8, 5 and 3 degrees (a few steps round) still get a ring of 8 edges or more.
It prints, for each loop, the edges, how far its points sit from the model's border and from the circle (in the result's edge lengths), the length against the circle's, the quad share
and the time.
`cargo test --release retopo::tests::timing -- --ignored --nocapture` times a 200k triangle torus to 2k, 8k and 30k quads, with the progress marks. `cargo test baking` has
the retopology through the export too (names that pair, UVs in the square, the pairing carried through the parts and the low's glTF written with each pair's triangles side by side).
The quads kept past the window (task 161) are tested without a window: `cargo test retopo::tests` (the wireframe's flags hide exactly the shared diagonals and every quad keeps its four
sides, a hidden half keeps its diagonal, a packed list, a fan of a quad reads back as its two triangles, a pairing is checked), `cargo test io::barro` (the pairing survives a save and
is skipped by an older reader's rules, is not written for triangles it isn't of, and is dropped on reading when it doesn't fit), `cargo test io::obj` and `io::glb` (quads in the `.obj`
read back as the same triangles, a `.glb`'s pairs side by side), and `cargo test app::files` (the window gets its quads back from a file and lets go of them when the triangles change).
`cargo test --release gpu_the_wireframe -- --test-threads=1` draws a ball of quads as a wireframe with and without the flags (the lines that go are the diagonals, none appear, flags with
no bit set draw the same picture); like the other `gpu_` tests it passes without a card and fails without one under `BARRO_GPU_TESTS=required`.

Lines on the clay (`lines.rs`) are tested without a window: `cargo test lines::` (the edge path is joined and the shortest against a plain Dijkstra, snapping a polyline, snapping again on a new mesh, the undo swap), `cargo test a_guide_line` (a guide becomes a chain of edges in the quad retopology), `cargo test seam_line` (the bake low's charts don't cross a seam line, and are left alone on another object), `cargo test drawing_and_taking_away` (undo and redo), `cargo test lines_drawn_on_objects` (the `.barro` round trip) and `cargo test a_line_over_edges` (dynamic topology).

The UV islands of the game export (`uvislands.rs`) are tested without a window: `cargo test uvislands` (a creature of merged balls thinned to 3000 triangles comes out in about ten islands, packed over 55% of the map, no flipped triangle, no overlap, stretch under 2; the count follows the number asked; the seams keep off the front; a doughnut is cut into disks; grainy clay stays in few islands; face sets and chosen edges stay seams). `cargo test --release measure_the_creatures -- --ignored --nocapture` prints charts, map use, stretch, seam habits and time for the planar charts and the islands on five models (`BARRO_UV_DUMP=<folder>` also writes the UV layout and five views of the islands as PPM files), and `timing_the_islands -- --ignored --nocapture` times an 80 thousand and a 210 thousand triangle low (1.8 and 5 seconds for 10 islands, 70% of a 4096 map).

The game export pair (`baking.rs`) is tested without a window: `cargo test baking` (names, UVs, seams, the same surface, paint, parts, levels, a retopology stand-in, exploding, the files read back through the importer) and `cargo test rebake`; `cargo test io::baking` is the high's split normals (a cube's corners are three points with the three face normals and the same positions and colour, a ball is unchanged, a fold splits only past the angle, the file welds back to the same cube through the importer); `cargo test --release timing_the_unwrap -- --ignored --nocapture` times the unwrap on 1.3 and 5.2 million triangles and the whole job from a 1.3 million triangle high.

`BARRO_PAINT_ANSWER=<keep|drop|ask>` (with `BARRO_PRINTFIT=...+plan+go` on a painted model, `BARRO_LOOK=painted`) answers the painting question Split to fit asks (Keep by default; `ask` leaves it on screen to shoot).

`BARRO_PRINTDEMO=<check|egg|ball>` opens on a model made for the print features (one of each trouble the check finds; a closed egg to split; a closed ball to hollow), scaled so it is millimetres. `BARRO_CHECK=thin1+only=holes+fix=close` opens the Print check (a limit in mm, only one kind showing and stepped to, a fix done after a moment), `BARRO_PRINTCUT=y50+keyed+go+apart` and `BARRO_HOLLOW=2+drains+go` do a split or a hollow by themselves; `scripts/captures/print-check.sh`, `print-fix.sh` and `print-cut.sh` drive them. `cargo test --release print_check_timing -- --ignored --nocapture` and `hollow_timing` time the check at 330 thousand, 1.3 and 5.2 million triangles and hollowing at 2 mm. `cargo test --release split_fit_timing -- --ignored --nocapture` cuts the shipped male figure, made 300 mm tall and subdivided to 5.5 million triangles (`BARRO_FIT_TRIS` for another size), into a 120 x 150 x 120 mm volume with 5 mm connectors and labels, and prints the wall pass, the plan, the cutting, and each part's size. `BARRO_PRINTFIT=120x120x150+plan+go` (with `BARRO_FIGURE=male BARRO_FIGURE_MM=300`) and `BARRO_PRINTBASE=round32+sunk+label=ORC_7+go` (with `BARRO_FIGURE_MM=32`) open and drive **Split to fit** and **Base**; `scripts/captures/print-fit.sh` and `print-base.sh`. `BARRO_ORIENT=fdm+over+search+turn1`, `fdm+tilt90+look60` (lies the figure on its back and looks from below; `look` and `tilt` are degrees), `resin+layers+step=islands|cups` and `angle50` open the **How it stands** part of the Print check and run it; `BARRO_PLATE=elegoo+go+largest+spacing5` (or `220x220`) opens **Plate** and lays out once there are parts (with `BARRO_PRINTFIT=...+plan+go+nospread` to make them); `BARRO_HOLLOW=2+go+suggest+drill` finds the cavities after a hollow and drills what is found; `scripts/captures/print-orient.sh` and `print-plate.sh`. `cargo test --release orient_timing -- --ignored --nocapture` times the overhang tint, the search for a better way up and the islands and cups on the shipped figure at 5.4 million triangles (twice: at 0.25 mm layers on a 0.5 mm grid, then at a resin printer's 0.05 mm layers on a 0.2 mm grid, where the budget of 1.2 thousand million cells lets it keep 0.051 mm layers: 5940 of them on 202 thousand columns, 0.65 to 1.2 s with the machine at a load of 40 on 24 cores, 0.55 s of it the rays); `plate_timing` splits it to fit a volume (`BARRO_PLATE_VOL=120x150x120`) and times laying the parts out; `drain_timing` times finding a cavity's holes on a hollow ball of 2.6, 10.5 and 0.65 million triangles.
