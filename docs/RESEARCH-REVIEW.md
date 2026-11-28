# Review of the sculpting research

A read of `docs/SCULPTING_RESEARCH.md` against Barro as it stands (commit 8ad698c) and Umber's
lessons (`docs/LESSONS.md`): what holds, what needs correcting, and the order to build it in.
Every finding worth doing is now a task on the board, tagged by phase.

## What holds up

- **Brush feel is the product.** The point that most brushes are `pos += normal * falloff` and
  feel like toothpaste is right, and Barro's first brushes are exactly that. Clay with a height
  cap, Dam Standard, Scrape, Polish and topological Move are the ones artists name, and each is a
  small change on top of `brush.rs`.
- **Silent toggles ruin work.** A pill on the view for anything left on that changes how a stroke
  lands (mirror, backface masking, world size) is cheap and fits Umber's "never let the machinery
  show".
- **Undo lag is Blender's worst flaw.** Barro's per-stroke undo already avoids it for sculpting.
  Topology changes (remesh, dynamic topology, booleans) will need their own undo, packed and off
  the UI thread, or they'll bring the lag back.
- **Remeshing must keep masks, face sets and colour.** Same idea as Umber's Update model, which
  carries paint across a changed mesh by nearest point; that code is a good starting point.
- **Linux pen support is a real gap** in this market, and Barro already has it from Umber.
- **The phases are the right shape:** feel first, then topology freedom and many objects, then
  painting, printing and posing.

## Corrections

- **Pages aren't Morton-ordered any more.** The Z-order curve gave loose pages (mean radius 0.65
  on a unit sphere); a median split gives 0.44, and that's what `mesh.rs` uses. The advice holds
  either way: anything that changes topology must patch pages locally, not resort the whole mesh
  on each dab.
- **Clay's height cap isn't free.** A stroke keeps each moved vertex's first position, but in a
  list, not by vertex. Looking it up per dab needs an index by vertex (a slot per vertex, filled
  for the stroke). Cheap, but it's work.
- **History Recall isn't free either.** Undo steps hold one stroke each. Brushing back an older
  state means rebuilding it from the steps, or keeping a snapshot when you pin a point in
  history (one copy of the positions: 60 MB at 5 million vertices). Snapshots on request are the
  simpler path.
- **A corner silhouette view isn't "almost zero" cost.** It draws the whole mesh again: at 5
  million triangles that's a second full pass. Small size, and redrawn only when the mesh or
  camera changed (LESSONS 9), keeps it cheap.
- **Ctrl is invert today.** The research's chords (Alt inverts, Ctrl paints a mask) are ZBrush's
  and Blender's. Worth switching before muscle memory sets in; a hand-off asks.
- **macOS and Windows** appear in the first signature feature. The starting decision is Linux
  first, so cross-platform pen work sits last.
- **The camera already has** orthographic, axis snaps with a smooth swing, turntable and free
  turning, and zoom to the cursor (from Umber). Focal length presets, bookmarks and the gizmo are
  what's left.
- **Market claims** (who has no Linux build, pricing) weren't checked here; they read right, but
  check before quoting them anywhere public.

## Order

1. **Phase 1, the feel:** chords, pressure and stabiliser, the brushes above, on-canvas size and
   strength, a surface ring, masking and auto-masking with pills, symmetry, the view (matcaps,
   silhouette, wireframe, focal length), save and open. Plus the stroke spikes and per-sample
   pen input already on the board.
2. **Phase 2, topology freedom:** dynamic topology, voxel remesh, decimation, many objects,
   gizmo, face sets, primitives, tube, lathe, trim, booleans, mask extract, history recall.
3. **Phase 3:** multiresolution, sculpt layers, vertex paint, reference images, the 3D printing
   kit, posing, renders.
4. **Phase 4:** radial menu, navigation presets, stamp library, Blender bridge, Windows and macOS.

Hand-offs ask about the chords, whether 3D printing is in scope, and whether painting belongs in
Barro or goes to Umber.
