# What Umber taught us about rendering and performance

Barro starts from Umber's experience (`/mnt/109313D2109313D2/projects/umber`, a GPU texture
painter on the same stack: Rust, wgpu, egui). Each lesson below is something Umber found out the
hard way, with the number that showed it, and what it means for a sculpting tool. Read this
before adding anything that runs every frame, touches the GPU, or holds memory.

## 1. Never hold the frame

A frame over about 20 ms is felt under a pen. Umber's worst freezes all came from doing a whole
job inside one frame:

- Opening a 4K project with 8 layers stood the window still for 3.5 s. Reading on a worker and
  sending a map a frame brought it to 0.15 s at most.
- Saving held frames up to 40 ms; copying a few layers a frame kept them under 20 ms.
- Bakes run a few views a frame and finish on a worker; Age and Wear redraw ten times a second,
  not on every slider tick.

**For Barro:** subdividing, remeshing, decimating, opening and saving a dense mesh all take
longer than a frame. Each runs on a worker from the start, with the view still turning while it
works and a plain line saying how far along it is. Nothing heavy is written "for now" on the UI
thread.

## 2. Work only where the stroke reached

Umber's biggest wins were all one idea: don't touch what didn't change.

- Painting under a filter composited the whole 4K texture each frame (6.6 ms); compositing only
  the tiles the stroke reached took 0.5 ms.
- Painting under other layers: only the reached tiles, so it costs about what painting the top
  layer does.
- A stroke copied only the tiles it could reach, so a short stroke at 4K holds 160 MB where it
  held 320.
- The brush shader stops before sampling anything for texels nowhere near the dab.

**For Barro:** this is the whole architecture. The mesh lives in spatial pages of 1024
vertices (`src/mesh.rs`). A dab asks which pages its sphere reaches and looks only inside them;
normals are refreshed for the moved vertices and their neighbours only; only changed pages go
to the GPU, joined into runs (`src/renderer.rs`). A dab on 1.3 million triangles sends a few
hundred KB, not 26 MB.

The pages' bounds are refitted once a frame, in `Dirty::finish`. A brush whose dabs search the
clay the dabs before them in the same frame carried away (Snake hook) finds stale bounds and
misses it: a fast hook left clay behind and dynamic topology split round it, 470 folded edges
and 1500 needles in a pull of eight radii. `Dirty::settle` refits just what each dab moved
(0.8 ms more brush time a frame at level 9), and a hook step is kept to 0.35 of a radius, the
hook falling behind the pointer and catching up rather than striding.

## 3. Keep what you built; update it, don't rebuild it

A UV edit on a million triangles took 600 ms (1.7 s while marking seams) because it rebuilt the
ray tree and edge graph each time. Carrying them over to the edited layout took it to 72 ms.

**For Barro:** the vertex adjacency, the page bounds and the picking pages are refitted after a
stroke, never rebuilt. Anything that changes topology (dynamic topology, remeshing) has to patch
these structures locally, and that's the hard part of dynamic topology, so design it first.

## 4. Readbacks stall; keep things on the GPU

Reading back from the GPU waits for everything before it.

- Starters and graphs that stayed on the GPU once drawn (mips made there too, only a 256 px copy
  read back for the thumbnail) took a smart material's longest frame from 124 to 67 ms, and
  opening a project from 253 to 108 ms.
- A smart material read each graph back three times; once, in one wait, took 374 to 295 ms.
- Export reads maps back on a worker: 160 ms at 4K and 675 ms at 8K, with the window never
  stopping.

**For Barro:** pick on the CPU (the mesh is already there) rather than reading depth back. If
something must come back (a baked map, a thumbnail), read the smallest copy, once, off the UI
thread.

## 5. Background work yields to the hand

Umber's shelf drew material balls on idle frames, but each held the frame up about 80 ms, so
after opening a model the brush lagged ten seconds or more behind the pen. Drawing them only
while the pointer rests fixed it; drawing them at 512 not 2048 took each from 60 to 100 ms down
to a few.

**For Barro:** thumbnails, matcap previews, autosave and anything "idle" stop the moment the pen
moves, and each slice of it fits in a few milliseconds.

Barro's pose release (a few pages of points a frame going into the mesh) found two more ways a slice
overruns its frame. A slice costs the frame more than its own time: every page it makes is sent to
the card and drawn, about 1.7 times the slice at level 9, so the budget is sized from what the last
frame cost as a whole (`frameclock::slice_budget_ms` on a frame no longer than 8 ms, divided by the
multiple read off the last frame), not from the slice's own milliseconds. And anything that watches
the mesh's revision and rebuilds when it changes (the mirror planes' cut through the model, 3 ms a
frame) runs every frame while pages land, so it waits as it does during a stroke. Past that, one
slice a frame is still one slice: the stages that do the most per page (settling normals and bounds,
eight times moving the points) go two pages at a time, so a frame overruns its budget by one small
unit and not by thirty-two pages.

A stamp dragged out to the size of the whole ball at level 9 (26 ms of brush and 170 ms of normals in one frame) went the same way: it is laid over frames
in slices of pages (`brush/stampsweep.rs`), each page taken back to where the stroke found it and laid again, the slice sized by the same frame-cost multiple, and
the stroke held open on release until the last page is in. Two things found on the way: a re-lay that measures its surface from the clay it laid last time leans
further every time (the normal is taken once, at the first lay), and `rayon` joins on a loaded machine make a slice's time swing by several times, so a slice's
own clock cuts it short but one unit can still overrun; keep units small.

## 6. Video memory only for what's used

- A 4K project with 8 layers went from 9.2 GB to 3.6 GB, so an 8 GB card can paint at 4K: extras
  made when first painted, masks one channel, undo packed in main memory with lz4.
- A fill nothing had painted on was kept as its settings: 10 fills at 4K went from 2.5 GiB to
  none.
- wgpu's default 128 to 256 MB memory blocks wasted about 600 MB; 4 to 16 MB blocks fixed it
  (`main.rs` sets the same here).
- A feature costs only while it's used: an always-on transmission texture took a 4K composite
  from 6.8 to 10.4 ms until it was only bound when painted.
- Running out of video memory closed Umber outright until error scopes caught it. Now it says so
  and carries on.

**For Barro:** vertices are 20 bytes (position plus a snorm16 normal, the spare slot for a
mask). Multires levels, layers and masks are made when first used. Undo lives in main memory,
packed. A 20-million-triangle sculpt must fit an 8 GB card.

## 7. Every core, in bands

Feather and blur ran on one core: 360 ms at 2048. A row band per core took 50 ms. The material
graph drew in bands too, under 40 ms at 512.

**For Barro:** brushes, normals and picking already use rayon a page per core. Keep work in
page-sized pieces so it splits naturally. Umber's `Rc` and single-threaded GPU sharing made
moving work to workers awkward later, so keep data `Send` from day one.

## 8. Shaders: stop early, spend per pixel

- Looks that weigh next to nothing aren't read: a live material close up went from 5.3 to 4.1 ms.
- Parallax steps once per screen pixel the shift spans, so a small GPU stops taking dozens of
  steps inside one pixel.
- Contact shading runs at half resolution, blurred along surfaces and upsampled by depth.
- Lighting from an HDR environment is prefiltered once on the GPU (13 ms) with nine spherical
  harmonics for diffuse, not sampled per frame.

**For Barro:** the clay shader's cavity comes from screen-space normal change, free. When
proper occlusion arrives, half resolution with a depth-aware upsample. Matcaps are one texture
read.

## 9. Don't draw what didn't change

Umber's shadow map is drawn only when the light or model changes; the shelf stopped copying
every graph each frame.

**For Barro:** the view is drawn only when the camera, size or mesh changed (`drawn` in
`app.rs`), and egui asks for a frame only when there's input, so Barro at rest costs nothing.
The corner silhouette (`corner.rs`) is a second full pass, 4.0 ms on the card at 5.2 million triangles
against 4.3 ms for the view itself, so it keeps the same rule one step further: it is drawn only when the
model or the turn changed (zooming and panning don't change it), and on a big model not more often than
every triangles / 25 000 ms (about 200 ms at level 9), with the last change always landing. While sculpting
at level 9 that is 356 draws in 2020 frames, about 0.7 ms a frame on average.

## 10. Measure everything, the same way every time

- A bench that drives the real app through its real input path, prints medians and p95, and
  closes (`BARRO_BENCH=<level>`, `src/bench.rs`). Vsync off while it runs, so the numbers are
  throughput and the GPU isn't idling at low clocks.
- An overlay of what each frame cost (F3).
- Compare runs taken back to back. A game running beside it skews everything: check
  `nvidia-smi` first. Umber's GPU tests failed in dozens when the GPU was busy; run them with
  `--test-threads=1`.
- The card slows itself down when it's idle, and a bench that draws now and then leaves it idle: on the RTX 4080 the clock went from
  2595 MHz to 255 in the middle of a drag that drew five frames a second, and the same draw of the same model timed 0.7 ms at the start
  and 6.6 ms at the end. A draw timed that way also makes the window wait for it (the bench polls the card until it's done), so the
  window's frame is the card's clock. Read a card time against the model alone in the same run (the extract preview costs about half
  again what the 5.2 million triangles do, at either clock), and read the window's own time without the wait (`waited_ms`).
- Bench on the integrated GPU now and then (`bench-igpu.sh` in Umber): it catches costs the
  RTX hides.
- Debug builds: dependencies at opt-level 2 so working on the app isn't miserable. Barro's own
  code gets opt-level 1 too, since a brush over a million vertices at 0 is unusable.

## 11. The pen is the product

- winit gives no pressure on X11. `src/pen.rs` (from Umber) reads XInput2 raw events on a thread
  and, on Wayland, the tablet protocol through octotablet.
- egui hands over every pointer position of a frame, but pressure was one value a frame, and
  the dabs were spaced from the last dab straight to each point, so a bend was cut. The audit of
  Umber called out polygonal strokes from this. Now the pen thread queues every raw event with
  its own pressure (`PenInput::take_readings`), the frame pairs them with the pointer positions
  (`strokepath::pair`), and `strokepath::Walker` lays dabs along the lines between them, carrying
  the gap since the last dab across samples and frames. A frame whose path would need more dabs than it can afford (6 ms of
  dabs, by what a dab has been costing lately, between 12 and 48) spaces them wider (never past
  0.4 of the radius) and presses the dabs it lays harder to match. On the bench's fast zigzag
  (16 samples a frame, a leg across the sphere each frame, level 8, five runs) that took the
  brush from 20.4 to 5.5 ms median and its p95 from 47.8 to 10.4 ms; the ordinary strokes stay
  at 0.6 ms.
- Strokes need a stabiliser (Umber's Steady: the brush trails the pen on a string) and a
  pressure curve.
- Every action has a pen-only path: dragging off the model turns the view, so you never need a
  keyboard to sculpt.

## 12. The viewport recipe that works

Draw offscreen with 4x MSAA into an sRGB view of an `Rgba8Unorm` texture, and register a plain
UNORM view of the same bytes with egui (it shows native textures with no colour conversion).
Resize the targets only when the size changes; reuse the egui texture id.

## 13. Testing and captures

- Screenshots and video only on a hidden Xvfb display (`scripts/capture.sh`), never the desktop
  someone is using. Vulkan still draws on the real card there; the log's `GPU:` line says which.
- Under Xvfb, frames never come faster than about 32 ms (the hidden display's presenting), so
  time Barro's own work (brush, normals, upload), not frame rate, there.
- A window that stays black is restarted once; the script does this.
- Use the release build for captures that must keep up with the pointer.
- GPU-free tests for the maths (mesh, brushes, camera, pen curve) so most of the suite runs
  anywhere. Umber's audit noted no CI at all: add a lavapipe job early.

- A card's own clock that reads 6.65 ms for a level 9 draw that is 0.72 ms a minute later is the card at its idle clock (`nvidia-smi` shows P3 and
  255 MHz), not the code: a whole bench run sits at one or the other, drag or no drag. Compare runs only within one state (the draw with nothing
  being dragged is the yardstick), and don't chase a number until it shows in both. Barro's sculpt layer drag (one storage read a point) cost 0.76 ms
  against 0.71 ms at full clocks; at the idle clock a second vertex buffer, no decoding and no derivative shading all read 6 to 7 ms like the plain draw,
  so none of them was kept.

## 14. Robustness Umber found it needed

Atomic saves (write to a temporary file, then rename), a recovery folder, undo budgets keyed to
memory, a project format with a version number from the first save, and never closing on a GPU
error.

## 15. Build narrow, then wide

Umber's audit: "built wide and fast with almost no outside use". Four overlapping ways to make a
material. For Barro, finish the sculpting loop (sculpt, subdivide, save, export) to a standard
someone would use before adding a second way to do anything.

## 16. Brushes on the card: what it bought and what it didn't (task 14)

Barro's brushes can run in compute (`src/gpubrush.rs`) for models over 16 million triangles. The card holds the model's rows (855 MB at 21 million
triangles, 254 MB at 5.2 million), a dab runs seven passes over the pages it reaches, and the window reads the changed pages back a few frames later
with no waiting. What the numbers said, on a 24 core processor and an RTX 4080 Super, five strokes at 21 million triangles, the card's time waited for:

- Ordinary strokes: brush 1.1 ms median (p95 2.2) against 5.1 (p95 7.3) on the processor. Frames that cost more than the draw: worst 168 ms against 645, and an undo frame 283 against 897.
- Fast zigzags (36 dabs a frame): the processor still wins on the median, 10.5 ms against 15, since each dab is seven dependent passes that cost about 0.3 to 0.5 ms
  however few pages they touch (neither fewer passes, 13 to 7, nor fewer workgroups, 2048 to 128, moved it by more than a tenth; the surface passes are a third of it). The card's p95 is better, 28 ms against 38, and its worst far better, 99 against 209.
- At 5.2 million the processor is quicker (1.9 against 1.3 ms for ordinary strokes, 5.8 against 22 for zigzags), so the card only takes over from 16 million (View > Brushes on the card from).
- The window's own memory at 21 million triangles went from 3.1 GB to 2.5 GB, and the card's from nothing extra to 855 MB for the rows.
- A page read back costs the window what it takes to compare the page with its own copy, not the card's wait, so landing runs a page to a core and keeps only the points that moved.
  Finding which picking pages a moved point touches was a sort of hundreds of thousands of numbers (the biggest cost on the window's side); a flag for each picking page does it in a few hundred microseconds.
- WGSL gave two surprises: a buffer written as storage can't be an indirect dispatch's arguments in the same compute pass (so the passes dispatch a fixed grid and the unused workgroups leave at once),
  and a barrier after an early return on a value read from storage is refused as non-uniform (so every workgroup reaches its barriers and only skips its work).
- The hitches (task 125) were all in the window's own work round the card, not on the card. Timing each stage on the window's thread at 21 million triangles: the end of a stroke sent every page it touched to the card again (the card had made them itself) in one frame, 244 ms; an undo or redo of a big step went in whole, 85 to 150 ms of normals and 190 to 230 ms of upload built on one core (the pages of a stroke lie all over the model, so runs of neighbouring pages are a page or two and the "big run on every core" rule never fired). Now nothing is sent at the end of a stroke, a press of undo takes the same slice a scrub does (what a frame has room for, learned from what a point costs including its upload), and the upload makes up every page on every core before any goes over. Undo frames at 21 million are 6 to 10 ms on the window's thread, and the end of a stroke costs the window a few milliseconds.
- Reads landing: a read of 256 pages used to go in whole, 3 to 6 ms and 20 or more when every point in it had moved (the before picture keeps each one, on one core). It goes in 64 pages at a time and a frame stops landing after 3 ms (one slice always goes), and only the slice's words are copied out of the mapping. A stroke that is waited for (a press that comes before the last read has) still lands everything.
- A bug found on the way: a press that came while the last stroke on the card was still waiting for its pages dropped that stroke, undo step and all (the bench at 21 million triangles lost seven strokes in eight this way, and allocated the before picture's 42 MB again each time, 16 ms). The press now finishes the old stroke first.
- Clay's and Grab's copy of the points as the stroke began is 16 bytes a point, 168 MB at 21 million triangles. Making it again for each stroke costs the press 3.3 to 4 ms
  (allocating it; clearing it is half a millisecond on the card) against 0.1 kept, so it's kept while Clay, Grab or another brush that uses it is in hand and let go of
  when the brush in hand doesn't (task 130).
- Left as it was: each dab's chain of passes (0.3 to 0.5 ms), so a zigzag of 36 dabs a frame still costs the card about 16 ms (the window doesn't wait for it); and a press that comes before the last read has waits for the reads (20 to 60 ms at 21 million, only when the pen goes down within a few frames of lifting).
- A queue on the card that only rewinds when it is empty overruns its room when its reader falls behind (task 127). The list of pages for the window to read back was a plain array with a count that went back to nought only once every page in it was taken; pages taken a few at a time and touched again were added again at the end, so on a busy machine the count passed the number of pages and the list ran into the per-page words beside it (stamps, so "page 9943" in a model of 2561). The window then indexed past its pages in `refit` and crashed, about one bench run in three at level 9 or 10. The list now wraps (a page is in it once at most, so it never holds more than the model's pages), and every number a read brings back is checked before use: a bad one is logged, counted and skipped, and the bench fails if any was refused.
