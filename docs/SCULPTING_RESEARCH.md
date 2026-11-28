# Barro — Competitive Research, Feature Gathering & Product Opportunity Dossier

> **Purpose:** Equip development of **Barro** (Rust + `wgpu` + `egui` + Morton-paged `rayon` mesh engine + native Linux Wayland/X11 pen input) with deep, artist-grounded research across the digital sculpting landscape—what competitors nail, what artists despise, the subtle quirks that make or break daily sculpting flow, and the exact gaps where Barro can genuinely outshine ZBrush, Nomad Sculpt, and Blender.

---

## 1. Executive Opportunity: Where Barro Can Shine

The 2025–2026 digital sculpting landscape has a glaring **three-way fracture**:

| Tool | What It Owns | Where It Hurts Artists |
| :--- | :--- | :--- |
| **ZBrush** (Desktop & iPad) | Unmatched 50M+ poly throughput, iconic tactile brush physics (`ClayBuildup`, `DamStandard`, `TrimDynamic`, `hPolish`, `Move Topological`), `ZRemesher`, Live Booleans, per-subtool undo & History Recall. | Infamously hostile 2.5D-era UI/UX, Maxon subscription outrage, warped default perspective camera, tiny sliders, **zero native Linux support** (fragile Wine tablet-pressure hacks). |
| **Nomad Sculpt** (iPad, Android, Win/Mac Desktop) | Clean modern UI, one-time purchase, beloved `Tube`/`Lathe`/`Trim`/`Shell` tools, real-time PBR + vertex painting, great mobile/desktop speed. | **No native Linux build**, growing UI clutter from v2.9+ feature density, separate per-platform licenses, weaker desktop keyboard+tablet ergonomics, lacks ZModeler/Live Boolean depth and studio auto-retopo. |
| **Blender Sculpt Mode** | Free, open-source, native Linux, unified with full 3D modeling/rigging/rendering pipeline, strong Face Sets & Cloth brushes. | Generalist-suite UI tax, notorious **multi-second Undo lag** on dense meshes, fragile **Multires spikes**, destructive **Dyntopo** (wipes UVs/attributes), and stroke jitter/feel complaints vs. ZBrush/Nomad. |
| **3DCoat** | True Voxel + Surface hybrid sculpting, industry-leading retopo & UVs, perpetual license option. | Cluttered technical multi-room UI, steep learning curve, dated viewport presentation. |
| **Substance 3D Modeler / MagicaCSG** | Effortless SDF/CSG blockout with smooth boolean fillets and zero topology stress. | Heavy/messy export meshes, poor fine organic micro-detailing; Modeler is Adobe subscription, MagicaCSG is Windows-only. |

### Barro's Unfair Advantages (Grounded in Its Current Architecture)

1. **ZBrush-Class Responsiveness Without ZBrush's 1999 UI (or Blender's Undo Freeze):**
   Barro's Morton-ordered spatial mesh paging (`PAGE = 1024` in `mesh.rs`), parallel per-page `rayon` dabs, dirty-page GPU uploads, and per-stroke vertex-delta undo (`brush.rs`) directly solve the two biggest technical complaints in Blender (viewport lag & undo stalls) while keeping a clean, modern codebase.
2. **First-Class Native Linux + Wayland/X11 Pen Tablet Support:**
   With native `octotablet` (`wayland-tablet-unstable-v2`) and raw X11 `XInput2` (`pen.rs`), Barro fills a massive vacuum: **there is no dedicated, ZBrush/Nomad-caliber native Linux sculpting app**. Artists leaving Windows (or frustrated by Wine dropping Wacom/Huion pressure after dialogs) are an eager, vocal early-adopter community.
3. **Calm, Craft-Tool UX ("Umber and brass"):**
   Full-bleed neutral-grey viewport, warm unobtrusive floating chrome, standard OS file/scene mental model, generous pen-friendly hit targets, and progressive disclosure—avoiding both ZBrush's arcane labyrinth and Nomad's creeping toolbar bloat.
4. **Best-of-Both-Worlds Workflow Synthesis:**
   Pair **ZBrush's tactile brush math & safety nets** (Backface Masking, History Recall, PolyGroups/Face Sets, Per-Object Undo) with **Nomad's frictionless modern tools** (Tube, Lathe, Trim/Slice, Extract Shell, real-time MatCap/PBR viewport) and **3D-printing readiness** (native mm units, Cut & Keying, decimation).

---

## 2. Deep Competitor Breakdown

### ZBrush (Desktop & iPad)
* **Most Loved:**
  * Raw polygon handling (tens of millions of polys feeling effortless).
  * Tactile brush math—brushes behave like physical clay/metal instruments rather than simple radial displacement.
  * **Per-subtool persistent undo history** + **History Recall / Morph Target brush** (paint an earlier state back onto part of your sculpt).
  * **Auto-masking suite** (Backface Masking, Topological, PolyGroup, Cavity).
  * **ZRemesher** (best-in-class flow-following quad retopology) and **Decimation Master** (preserves crisp edges while slashing polycount 80–90%).
  * **Live Booleans** & **ZModeler** for seamless hard-surface inside a sculpt app.
  * Tiny **Silhouette thumbnail** in the top-left corner for instant macro proportion checks.
* **Most Loathed:**
  * Legacy **2.5D canvas architecture**: "Tool" vs. "Document" vs. "Project" confusion; forgetting to press `T` (Edit Mode) stamps flat 2.5D copies onto the canvas; accidentally saving a Document saves a flat image instead of your 3D mesh.
  * **Hostile default UI**: Vital features buried 4–5 palettes deep, microscopic sliders/text that fight pen tablets, mandatory custom UI setup just to be productive.
  * **Navigation & Camera quirks**: Background-vs-mesh drag dichotomy (accidentally smearing your sculpt when trying to orbit), unnatural default perspective/fisheye lens ("big nose" portrait distortion), finicky off-center pivot behavior.
  * **Silent forgotten toggles**: Leaving Backface Masking, Local Symmetry, or Dynamic Brush Size on silently breaks strokes for 15 minutes before you realize why.
  * **Maxon subscription pricing** and no native Linux build.

### Nomad Sculpt (Mobile & Desktop)
* **Most Loved:**
  * Instant flow state—modern, intuitive, touch/stylus-first UI that feels like Procreate for 3D.
  * **Tube Tool** (draw splines in space or snapped to surfaces, per-point radius/profile/twist) and **Lathe Tool**—unmatched for hair, cables, armor trims, and props.
  * **Trim / Split / Slice** (Lasso, Line, Rect, Polygon) with clean automatic hole capping.
  * **Mask Extract / Shell** for instant armor plates and clothing layers.
  * **Built-in real-time PBR lighting, MatCaps, post-processing, and vertex painting**—artists produce portfolio-ready renders directly in the app.
  * Fast Voxel Remesher, Dynamic Topology, VDM brushes, one-time purchase model.
* **Most Loathed / Missing:**
  * **No native Linux desktop build** (requires Wine/Proton workarounds); separate licenses per platform store.
  * **Increasing UI clutter** as features pile up (users ask for workspace decluttering & customizable toolbars/presets).
  * **No true non-destructive Live Booleans / modifier stack** or **ZModeler**-style edge-loop hard-surface editing.
  * **No native real-world metric units (mm)** (3D printers hack "1 unit = 1mm").
  * Missing desktop power-user ergonomics (deep keyboard+tablet chord workflows, per-object undo history, quick-access mask visibility toggles).
  * Stability/lag spikes on heavy dynamic stroke history & dense curve ops on mid-tier hardware.

### Blender Sculpt Mode
* **Most Loved:**
  * Free, open-source, native Linux with solid Wayland/X11 tablet support.
  * All-in-one pipeline (sculpt -> retopo -> UV -> rig -> render in one file).
  * **Face Sets** (fast, flexible region painting/isolation/hiding), **Cloth/Pose/Elastic Deform** brushes, and **`Shift+R` visual voxel-size grid preview** right on the mesh surface.
* **Most Loathed:**
  * **Global Undo lag & memory bloat**: `Ctrl+Z` can freeze the UI for seconds on multi-million poly meshes—the single biggest flow-killer.
  * **Disjointed three-workflow mess**: Voxel Remesh, Multiresolution, and Dyntopo don't talk cleanly to each other.
  * **Multires spikes**: Changing subdiv levels or base geometry frequently causes exploding polygon spikes.
  * **Dyntopo destructiveness**: Silently destroys UVs, vertex paint, and attributes, and hits a performance wall around a few hundred thousand tris.
  * **Brush feel & pressure response**: Frequently described as softer/jitterier than ZBrush/Nomad out of the box without tweaking spacing, falloff, and auto-smooth.

### 3DCoat, Substance 3D Modeler & MagicaCSG (The Voxel/SDF Lessons)
* **Key Takeaway Artists Love:** Sculpting in **voxels or SDFs** during blockout means **zero polygon stretching, zero tearing, effortless holes/merges, and smooth mathematical bevel/fillet blending**.
* **Key Limitation:** Pure SDF/voxel tools struggle with crisp micro-surface pores/wrinkles and output dense uniform grids that require decimation/retopology.
* **Lesson for Barro:** Even as a high-speed polygon-mesh sculptor, offering **non-destructive primitive/tube/SDF blockout** + **one-tap Voxel Remesh with live resolution preview** gives artists 90% of the SDF joy with 100% of mesh micro-detailing power.

---

## 3. Most Loved Features & Why They Work (The "Must-Haves")

### A. Brush Physics & "Tactile Clay Feel" (The #1 Differentiator)
Many amateur sculpting apps fail because every brush is just `pos += normal * falloff * strength`. That feels like pushing wet toothpaste. Here is why pro brushes feel like physical clay:

1. **Clay / ClayBuildup (The Slab & Rake):**
   * *Why it feels right:* Instead of endlessly mounding up on overlapping strokes, true **Clay** computes a target plane slightly offset above the local surface and pulls vertices *toward that plane* (height-capped per stroke!). **ClayBuildup** pairs this with a **square/soft-box alpha** and controlled accumulation so overlapping strokes leave subtle anatomical striations like laying strips of wet clay on an armature.
   * *Barro action:* Upgrade `Tool::Clay` with per-stroke elevation clamping (reading from the stroke's initial `original_pos` snapshot!) and add a dedicated `ClayBuildup` preset with square-soft alpha.
2. **DamStandard / Carve (The Chisel & Knife):**
   * *Why it feels right:* Simultaneously pushes the center **inward** along the normal *and* **pinches/lifts the rim** slightly outward—mimicking displaced clay piling up beside a metal loop tool. Instant crispness for eyelids, lips, scars, and cloth folds.
3. **TrimDynamic / Scrape (The Mason's Trowel):**
   * *Why it feels right:* Samples the average surface plane at initial contact (or continuously with plane-lock) and **only pushes down peaks above the plane** while leaving valleys untouched. Turns blobby clay into crisp planar rock, stylized hair, and armor facets.
4. **hPolish / Polish (The Sanding Block):**
   * *Why it feels right:* Curvature-aware planar smoothing—irons out wobbles and lumps while preserving sharp crease boundaries and silhouette corners, unlike naive Laplacian Smooth which shrinks and melts volume.
5. **Move Topological (Surgical Elastic Pull):**
   * *Why it feels right:* Uses **geodesic/topological connectivity distance** (BFS along `vn` edges from the picked vertex) rather than pure Euclidean sphere distance! Pulling an upper lip, eyelid, finger, or ear **never** drags the lower lip, cheek, or neighboring finger sitting 2mm away in 3D space.
   * *Barro action:* `mesh.rs` already maintains compressed `vn` vertex-neighbor adjacency—topological BFS within radius `r` is fast and clean to add!
6. **SnakeHook & Elastic Grab:**
   * *SnakeHook:* Pulls continuous organic tendrils (horns, tails, hair tips, ears) following cursor drag with smooth normal/tangent twist. Becomes magical once paired with Dyntopo or Voxel Remesh.
   * *Elastic Grab:* Volume-preserving Kelvinlet-style elastic deformation for broad anatomical proportion fixes without pinching.
7. **Essential Stroke Engine Modifiers:**
   * **Constant-Distance Dab Spacing:** Resample pointer motion by arc length (e.g., `spacing * radius`) so fast strokes don't leave dotted beads and slow strokes don't explode into spikes.
   * **LazyMouse / Stroke Stabilizer:** Weighted spring trailing behind the cursor with a visible tether line; eliminates hand jitter on long creases and armor panel lines.
   * **Quick Modifiers (Universal Muscle Memory):**
     * Hold `Shift` = temporary **Smooth** (using Smooth brush's own remembered strength!).
     * Hold `Alt` (or stylus barrel button / eraser end) = **Invert** (carve instead of build).
     * Hold `Ctrl` = **Mask** paint (and `Ctrl+Alt` = unmask).
   * **On-Canvas Brush Sizing & Strength Drag:** Hold `F` (or right-click/chord drag) horizontally for Radius, vertically for Strength—with live visual ring preview. Never force the artist to look away at a corner slider!
   * **Screen-Space vs. World-Space Brush Radius:** Screen-space ("Dynamic" in ZBrush) as default so zooming in naturally scales detail down; toggleable World-space for CAD/hard-surface consistency.
   * **3D Surface-Aligned Hover Ring Cursor:** Ring conforms to the hit surface normal, showing outer radius, inner falloff, active color cue (e.g. brass = build, terracotta/blue = invert/smooth, charcoal = mask), plus **mirror/radial ghost rings** where symmetry will strike.

### B. Masking, Auto-Masking & Face Sets (Surgical Control)
* **Masking Suite:**
  * Paint Mask, Lasso Mask, Box Mask, Gradient/Line Mask.
  * One-click / radial actions: **Invert**, **Clear**, **Blur**, **Sharpen**, **Grow**, **Shrink**, **Mask by Cavity / Curvature**.
  * **Mask Extract / Shell:** Extrude masked region into a new solid mesh with live thickness preview + smooth border option (instant armor plates, capes, collars, boots).
* **Auto-Masking (High ROI, Huge Artist Love):**
  * **Backface Masking:** Ignore vertices whose normal points away from the camera/dab normal (`dot(n, view_or_dab_n) < threshold`). Mandatory for ears, cloth, eyelids, wings.
  * **Topological Auto-Masking:** Only affect vertices connected topologically within radius from the picked hit vertex.
  * **Face Set Auto-Masking:** Lock stroke to the Face Set under stroke start.
  * **Cavity / Peak Auto-Masking:** Restrict strokes/painting to crevices or raised ridges.
  * *Crucial UX rule:* Whenever *any* auto-mask is enabled, show a crisp, clickable **active-state pill** at the edge of the viewport so the artist NEVER forgets it's on!
* **Face Sets / PolyGroups:**
  * Paint/assign integer group IDs per face/vertex, rendered as subtle tinted pastel overlays (toggleable).
  * Actions: Isolate/Hide group, Auto-mask by group, Polish/Relax group border, Crease border, Split groups into separate objects.

### C. Topology Freedom (Never Fight the Wireframe)
1. **Voxel Remesh (with Live Surface Grid Preview):**
   * Rebuilds clean, uniform, watertight geometry after stretching/combining parts.
   * **Steal Blender's best UX:** Holding a hotkey (e.g. `Shift+R`) overlays an actual 3D voxel-size grid right on the clay surface as you drag left/right, then `Ctrl+R` executes!
   * **Outshine Blender/ZBrush:** Automatically **reproject vertex colors, masks, and face sets** onto the remeshed surface via nearest-point lookup so remeshing never wipes your paint or mask work!
2. **Local Dynamic Topology (Dyntopo / Sculptris Pro):**
   * Subdivides long edges and collapses short edges *only* under the brush stroke. Essential for SnakeHook, spontaneous sketching, and sharp creases without remeshing the entire model.
3. **Subdivision Levels (Multiresolution):**
   * Clean Catmull-Clark / Loop subdivision hierarchy for final production detailing (sculpt broad silhouette at Lv 1, muscles at Lv 3, skin pores at Lv 5), with solid displacement encoding so stepping levels never produces Blender-style spikes.
4. **Detail-Preserving Decimation (QEM):**
   * Shrinks a 2M-tri sculpt down to 150k tris while keeping sharp edges intact—critical for 3D-printer slicers and game engines.

### D. Blockout & Hard-Surface Generators (Nomad's Crown Jewels)
* **Primitives with Live Parameters:** Sphere, Cube (rounded/subdivided), Capsule, Cylinder, Cone, Torus—editable parameters before baking to sculpt mesh.
* **Transform Gizmo:** Clean 3D Move/Rotate/Scale gizmo with easy pivot snapping (center, bottom, cursor, mask centroid) + soft-masked posing!
* **Tube Tool:** Draw a 3D spline (free in view plane or surface-snapped), edit control points & per-point radius/twist, pick cross-section profile (round, flat strap, square, star/hair lock). Artists *adore* this for stylized hair, ropes, hoses, jewelry, and armor trim.
* **Lathe / Revolve Tool:** Draw a 2D silhouette curve to spin symmetrical objects (vases, columns, helmets, gun barrels, wheels).
* **Trim / Slice / Split Tools:** Lasso, Line, Rectangle, and Curve cuts that cleanly trim away geometry (auto-capped!) or split one mesh into two clean capped pieces.
* **Boolean Operations (Union, Subtract, Intersect):** Ideally non-destructive during blockout (even better with optional SDF smooth-union radius for organic blending before remeshing!).

### E. Non-Destructive Safety Nets
* **Per-Object Undo History + Visual History Scrubber:**
  * ZBrush's most missed feature when artists switch to Blender. Each scene object keeps its own delta history stack, scrubbable via a subtle timeline bar.
* **History Recall / Morph Target Brush:**
  * Pin any point in the undo timeline (or store a Morph Target snapshot) and **brush that earlier geometry selectively back** onto your current sculpt.
  * *Engineering win:* Barro's `brush.rs` already records per-stroke original vertex positions (`moved` deltas)—building History Recall & Morph Targets on top of this is remarkably natural!
* **Sculpt Layers:**
  * Additive vertex-displacement layers with strength sliders (0–100%, even negative/overshoot!) and visibility toggles (great for pore intensity, scars, facial expressions).
  * *Anti-trap rule:* Clearly warn or offer one-click "Bake & Preserve Layers" before any topology-changing remesh so layers never silently corrupt.

### F. Viewport, Inspection & Presentation Quality-of-Life
* **Studio Clay + MatCap Library:**
  * Barro's existing `clay.wgsl` (view-space key/fill/bounce + screen-space `fwidth(n)` cavity + rim) is already a fantastic default!
  * Add fast MatCap switching: *Terracotta/Chavant*, *Neutral Studio Grey*, *High-Gloss Ceramic / Chrome* (lump & surface-flow detector!), *Zebra / Curvature stripes* (hard-surface continuity check), and *Flat Unlit* (for polypaint).
* **One-Tap Pure Black Silhouette Toggle + Corner Silhouette PiP:**
  * One key turns the model into a solid black silhouette against light ground to judge gesture/proportions.
  * Even better: an optional tiny **Picture-in-Picture (PiP) Silhouette / Full-Figure Viewport** in a corner—lets you sculpt an eyelash zoomed-in 500% while constantly seeing the full silhouette read!
* **Portrait-Friendly Camera Defaults:**
  * Real-world focal length control with quick presets (`35mm`, `50mm`, `85mm Portrait`, `Ortho`). Default around `50–65mm` (never ZBrush's fisheye default).
  * **Camera Bookmarks** (save/recall favorite angles with smooth interpolation—invaluable for checking likeness or rendering turntables).
  * **Axis Snap Cube / Orientation Gizmo** (click Front/Right/Top or hold `Shift` while orbiting to snap to nearest orthographic axis, matching ZBrush/Nomad muscle memory).
* **Built-In Reference Board / Ghost Overlay:**
  * Drop reference PNG/JPGs into a floating canvas-corner pinboard OR lock a semi-transparent ghost overlay to Front/Side ortho views—no fighting external PureRef window focus on Linux/Wayland!
* **Vertex Painting (Polypaint) + Real-Time PBR:**
  * Per-vertex RGBA + Roughness + Metallic painting with cavity masking and simple 3-point/HDRI studio lighting—turns Barro into a complete concept-to-portfolio showcase like Nomad.

### G. 3D Printing & Miniature Sculptor Toolkit (Massive Growing Niche!)
Tabletop miniature and collectible sculptors are one of the fastest-growing user bases buying Nomad/ZBrush—and they face constant avoidable friction:
* **Real-World Millimeter Units:** Display live bounding-box dimensions (`W × H × D mm`), unit scale selector, and toggleable **scale reference ghosts** (e.g., 28mm/32mm tabletop base, 75mm bust plinth, 180cm human figure).
* **Watertight / Manifold Inspector:** Highlight non-manifold edges, holes, and thin walls (`< 1.0mm` heatmap!) right in the shader.
* **Cut & Keying Tool:** Slice a miniature cleanly at wrists/waist/capes and **automatically generate matching male/female interlocking pegs/sockets with configurable resin clearance tolerance** (default `0.15mm`)! Nobody makes this painless natively—this alone would go viral in the miniature-sculpting community.
* **Hollowing & Drain Holes:** Shell interior with target wall thickness (`1.5–2.0mm`) and cylinder-punch drain holes.
* **Clean Slicer Export:** Built-in detail-preserving Decimation + one-click `.stl` / `.3mf` / `.obj` export at exact mm scale.

---

## 4. Most Loathed Quirks & Anti-Patterns (Strict Rules for Barro)

| Competitor Trap | Why Artists Hate It | Barro Design Rule |
| :--- | :--- | :--- |
| **ZBrush 2.5D Canvas / "Tool vs Document"** | Beginners accidentally stamp flat copies or save a PNG instead of their 3D model. | Pure 3D scene always. Standard `New / Open / Save / Export` + automatic crash recovery snapshots. |
| **ZBrush Silent Toggles** | Forgetting Backface Mask, Local Symmetry, or World Size ruins 15 minutes of work. | Subtle, clickable **Active-State HUD Pills** (e.g., `[Sym X] [Backface] [Topo] [World Size]`) whenever non-default constraints are on. |
| **ZBrush Fisheye Perspective** | Portraits look right in-app and grotesque everywhere else. | Standard perspective math with portrait-friendly focal length (50–85mm) + quick Ortho toggle. |
| **ZBrush Micro-Sliders & Nested Menus** | Pen tips slip off 8px sliders; tools hide 4 menus deep. | Generous pen-friendly sliders/hit targets, flat calm panels, and a **cursor-centered Radial Quick Menu** (`Space` / stylus button). |
| **Blender Multi-Second Undo Lag** | `Ctrl+Z` freezes flow on 2M+ poly meshes. | Keep Barro's per-stroke vertex-delta undo; store topology ops asynchronously/compressed; support per-object undo stacks. |
| **Blender Dyntopo Wiping Attributes** | Entering Dyntopo or remeshing silently obliterates vertex colors/masks. | Automatically transfer/reproject vertex colors, masks, and face sets across remesh operations. |
| **Blender Multires Spikes** | Stepping subdiv levels explodes vertices. | Encode subdivision displacements cleanly in local tangent frames; validate manifold connectivity before subdividing. |
| **Locked-In Navigation Muscle Memory** | ZBrush, Blender, and Nomad users fight conflicting orbit/pan/zoom chords. | Keep Barro's natural cursor-pivot default (`camera.rs`), AND ship day-one **Navigation Presets** (*Barro*, *Blender*, *ZBrush*, *Maya/Industry*). |
| **Linux Tablet Pressure Dropouts** | Pressure dies after opening a dialog or switching windows (Wine/XWayland). | Keep Barro's native Wayland `zwp_tablet_v2` + X11 `XInput2` pipeline, expose a live **Pen Diagnostics & Pressure Curve** popover, and support stylus tilt + eraser end. |
| **Nomad Toolbar Bloat** | Adding power features slowly crowds out the canvas. | **Progressive Disclosure:** Keep the viewport calm; show only Size/Strength/Tool/Symmetry by default, tuck deep brush math into expandable drawers. |

---

## 5. High-Impact "Signature Features" Where Barro Can Outshine Everyone

If Barro nails even 4–5 of these cleanly, artists won't see it as "yet another indie sculpt demo"—they'll actively recommend it:

1. **Zero-Lag 5M–10M+ Poly Sculpting + Instant Undo on Linux, macOS & Windows** (powered by Morton pages, `rayon`, dirty-page `wgpu` uploads, and delta undo).
2. **First-Class Pen & Wayland/X11 Ergonomics** (pressure curve, tilt-aware brushes/alphas, stylus eraser = smooth/invert, on-canvas drag for Size & Strength, cursor-centered Radial Quick Menu).
3. **Corner Silhouette PiP + Instant Inspection Modes** (one-tap pure black silhouette, glossy lump-checker MatCap, wireframe overlay, and an optional live corner silhouette thumbnail).
4. **Visual History Scrubber + History Recall Brush** (built straight on Barro's vertex-delta undo—paint back any earlier state locally with a single brush!).
5. **Pain-Free Voxel Remesh with Live Surface Grid Preview + Attribute Preservation** (keeps your masks, face sets, and vertex colors intact across remeshes!).
6. **Nomad-Grade Blockout Toolkit (`Tube`, `Lathe`, `Trim/Slice`, `Mask Extract`)** inside a crisp desktop-native app.
7. **Built-In 3D Print & Miniature Mode** (mm readout, scale ghosts, thin-wall heatmap, detail-preserving decimation, and **one-click Cut & Keying** with tolerance gap).

---

## 6. Phased Feature Roadmap (Mapped to Barro's Architecture)

### Phase 1 — Make the Core Clay Feel Legendary (Foundation & Flow)
*Target: A single sculpting session feels genuinely addictive, fast, and pro-grade.*
- **Symmetry (`brush.rs`, `renderer.rs`):** Mirror X/Y/Z, Radial Symmetry (N-fold around axis), Local vs. World symmetry, optional subtle mirror-plane line + **symmetry ghost cursor rings**.
- **Pro Brush Math (`brush.rs`):**
  - Upgrade `Clay` with stroke-height clamping + add `ClayBuildup` (square soft alpha).
  - Add `DamStandard` (carve + rim pinch), `Scrape / TrimDynamic` (plane-locked clip), `Polish / hPolish` (curvature-aware), `Crease`, `SnakeHook`, and `Move Topological` (BFS over `mesh.vn`).
  - Constant-distance dab resampling along pointer path + **LazyMouse / Stroke Stabilizer** (with tether line).
  - Universal chords: `Shift` = Smooth, `Alt` / stylus eraser = Invert, `F` / `Shift+F` = on-canvas Size & Strength drag.
  - Per-brush & global **Pressure Curves** (size & strength mapping) + **Stylus Tilt** angle support (`pen.rs` already captures `tilt: [f32; 2]`!).
  - Screen-space vs. World-space brush radius toggle.
- **Masking & Auto-Masking (`mesh.rs`, `brush.rs`, `clay.wgsl`):**
  - Per-vertex `mask: Vec<f32>` (0..1) shaded smoothly in `clay.wgsl`.
  - Paint Mask (`Ctrl` chord), Invert, Clear, Blur, Sharpen, Box/Lasso Mask.
  - **Backface Masking** & **Topological Auto-Masking** + visible **Active-State HUD Pills**.
- **Viewport & Inspection (`camera.rs`, `renderer.rs`, `clay.wgsl`):**
  - 3D surface-aligned **Hover Brush Ring** (outer radius + inner falloff + normal tilt).
  - **MatCap texture support** (ship 5–6 curated built-in MatCaps: Terracotta, Chavant Grey, Clay Warm, Ceramic Gloss, Curvature/Zebra) alongside the procedural studio clay shader.
  - **Pure Black Silhouette toggle**, **Wireframe overlay** (adaptive opacity), **Corner Silhouette PiP**.
  - **Orthographic / Perspective toggle** + **Focal Length slider** (`35mm`, `50mm`, `85mm`, `Ortho`) + **Orientation Axis Gizmo**.
- **Essential File I/O & Safety:**
  - Native `.barro` project format (saves meshes, masks, camera, settings).
  - Import/Export `.obj`, `.stl`, `.glb`/`.gltf`.
  - Auto-save & crash recovery + Undo/Redo stack (`Ctrl+Z` / `Ctrl+Shift+Z`).

### Phase 2 — Full Multi-Object & Topology-Free Sculpting Workflow
*Target: Build complete characters, creatures, and hard-surface props from scratch.*
- **Scene Outliner & Multi-Object (Subtools):**
  - Hierarchical tree with folders, visibility, lock, Solo/Isolate, Ghost/Dim inactive meshes, duplicate/mirror/merge, and **per-object undo stacks**.
  - **Transform Gizmo** (Move/Rotate/Scale + Pivot-to-Mask / Pivot-to-Bottom / Pivot-to-Center).
- **Topology Freedom (`mesh.rs`):**
  - **Voxel Remesher** (SDF + Dual Contouring / Surface Nets in Rust, parallelized with `rayon`) with **live voxel-size grid preview on the mesh** and automatic **mask / face-set / color transfer**.
  - **Local Dynamic Topology (Dyntopo)** for SnakeHook & fine local carving.
  - **Detail-Preserving QEM Decimation** for clean lightweight exports.
- **Face Sets / PolyGroups:**
  - Per-triangle or per-vertex group IDs, paint/lasso assignment, isolate/hide, auto-mask by group, border polish, split-by-group.
- **Blockout & Hard-Surface Tools:**
  - Parametric **Primitives** (Sphere, Rounded Cube, Capsule, Cylinder, Torus).
  - **Tube Tool** (surface-snapped or 3D spline, per-point radius & profile).
  - **Lathe Tool** (2D curve revolve).
  - **Trim / Slice / Split** (Lasso, Line, Rect) with auto-capping.
  - **Mask Extract / Shell** (live thickness preview -> new object).
  - **Boolean Union / Subtract / Intersect** (with optional smooth-blend SDF option before meshing).
- **History Scrubber & History Recall / Morph Target Brush:**
  - Scrubbable per-object history bar + pin any historical state and brush it back locally.

### Phase 3 — Painting, Layers, Production & 3D Printing Powerhouse
*Target: End-to-end showcase, production readiness, and 3D-print dominance.*
- **Vertex Painting (Polypaint) + Real-Time PBR:**
  - Per-vertex Albedo + Roughness + Metallic + Cavity-masked painting + customizable 3-point/HDRI studio lighting + Turntable & high-res PNG render export.
- **Sculpt Layers:**
  - Non-destructive displacement layers with opacity sliders, invert/overshoot, mask-erase, and safe auto-bake prompts before topology edits.
- **Clean Subdivision / Multiresolution Levels:**
  - Tangent-frame displacement subdivision levels + detail reprojection after retopology.
- **Built-In Reference Image Overlay:**
  - Floating corner reference pinboard + camera-locked ortho ghost planes with opacity slider.
- **3D Printing & Miniature Toolkit:**
  - Real-world mm dimensions & scale reference ghosts (28mm/32mm/75mm).
  - Watertight/manifold checker + thin-wall heatmap.
  - **Cut & Keying Tool** (auto male/female pegs with configurable clearance tolerance) + Hollowing & Drain Holes.
- **Posing & Deformers:**
  - Mask-based soft-falloff Transpose/Bend/Twist + lightweight proxy armature posing.

### Phase 4 — Power-User Ergonomics & Ecosystem
- **Cursor-Centered Radial Quick Menu** (customizable slices for favorite brushes, masks, symmetry, remesh).
- **Navigation & Hotkey Presets** (*Barro*, *Blender*, *ZBrush*, *Nomad*) + full keybinding editor.
- **Custom Alpha & VDM Stamp Library** (import PNG/16-bit/EXR height & vector displacement stamps).
- **Blender Live Bridge** (one-click send/receive via IPC/temp GLB, similar to GoZ / Nomad Connection).
- **Cross-Platform Pen Parity** (Windows Ink / macOS AppKit tablet events alongside Linux Wayland/X11).

---

## 7. Quick Architecture Notes Specific to Barro's Codebase

* **`mesh.rs` (Morton-paged `SculptMesh`):**
  * Adding parallel per-vertex attributes (`mask: Vec<f32>`, `color: Vec<[f32; 4]>`, `rough_metal: Vec<[f32; 2]>`, `face_set: Vec<u32>`) fits the Morton page layout cleanly—keep hot sculpting buffers (`pos`, `nrm`, `mask`) contiguous and upload only `Dirty::pages` to `wgpu` storage/vertex buffers.
  * When implementing **Voxel Remesh** or **Dyntopo**, re-run `morton_sort` afterwards (or maintain spatial hash/chunked pages for Dyntopo so edge splits don't force full-mesh resorts on every dab).
* **`brush.rs` (Delta Undo -> Free Power Features):**
  * Because each stroke already captures initial vertex positions for every moved vertex, **History Recall**, **Morph Target**, and **Clay height-clamping** (measuring offset relative to stroke-start `original_pos` instead of iteratively compounding each dab!) require minimal extra memory and zero architectural rewrites.
  * `Move Topological` can run a fast radius-bounded BFS/Dijkstra on `mesh.vn_start` / `mesh.vn` starting from the hit triangle's vertices, weighting falloff by geodesic edge distance instead of Euclidean distance.
* **`pen.rs` (Already Has Tilt!):**
  * `PenSample` already exposes `pressure` and `tilt: [f32; 2]`. Expose a configurable **Pressure Curve** (cubic Hermite / gamma) and use `tilt` to steer chisel/rake alpha orientation or flatten-plane angle—an immediate tactile delight on Wacom/Huion pens.
* **`shaders/clay.wgsl` & `renderer.rs`:**
  * MatCap sampling is a 3-line addition using view-space normal `n.xy * 0.5 + 0.5`!
  * Corner **Silhouette PiP** can reuse the exact same vertex buffer with a tiny second viewport scissor + flat silhouette fragment shader—almost zero GPU cost and huge artist utility.
  * Keep vertex mask tinting, Face Set tinting, cavity darkening, and thin-wall/wireframe overlays cleanly toggleable via uniform flags in `Globals`.
