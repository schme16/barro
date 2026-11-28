# Barro

A digital sculpting tool for Linux, pen first: start from a ball of clay, push, pull, smooth and
carve it up to millions of triangles. In the vein of Nomad Sculpt and ZBrush. Barro is Spanish
for clay.

Early days: a sphere at the detail you pick, seven brushes, mirror, undo.

## Run it

```bash
cargo run --release
```

- **Sculpt:** drag on the model. **Ctrl** or **Alt** digs instead of building; **Shift** smooths.
- **Turn the view:** drag off the model, or right drag. **Shift**+drag off the model pans,
  **Ctrl**+drag zooms, middle drag pans, the wheel zooms.
- **Look from a side:** the gizmo at the top right of the view shows which way the model sits; click
  a dot (X is Right, Y is Top, Z is Front, the rings are Left, Bottom and Back) and the view swings
  round to look from there, and a click on the side you're already on goes to the opposite one. Hold
  **A** while you turn the view and it settles on the nearest side. On the number pad, **1** looks from the front, **3** from the right and **7** from the top; with **Ctrl** the opposite side (the number row still picks brushes). The gizmo also says the lens.
- **The whole model in the corner:** **View > Whole model in the corner** puts a small black silhouette of the whole model under the gizmo, turned the way you look, with a box for what the view covers; a click on it frames the model. Close up you always see where you are.
- **Lens:** **View > Lens** picks 24, 35, 50, 85 or 135 mm, or **Orthographic**; the model stays the same
  size on screen as the camera moves in or out. 50 mm is the start. **View > Saved views** keeps the
  camera under a name (type one and **Save this view**, or save with none for View 1, View 2...); a click
  on a name swings back to it, and saving under a name already used replaces that view. They're kept in the project.
- **Brushes:** the panel at the top left of the view lists them in groups (Build, Shape, Carve, Move and mask); click one, or press its key. **1** to **9** and **0** are the ten you reach for most (Draw 1, Clay 2, Clay buildup 3, Inflate 4, Smooth 5, Flatten 6, Pinch 7, Grab 8, Dam standard 9, Mask 0); the rest have a letter that says their name (Crease is **C**, Scrape **R**, Polish **P**, Face set **G**, History **T**), and each key shows beside its brush and in its hover words. Click the panel's header to fold it down to the brush in hand. Clay lays a layer and stops however often you go over it; Clay buildup lays strips with a square, soft tip that turns with your stroke, and each new stroke adds a layer. Dam standard cuts a channel along your stroke with a lip either side (eyelids, lips, scars, folds); Crease cuts a sharp line; Alt raises either one instead. Both wait for a little travel to know which way you're going, and masked clay stays put. **Scrape** planes off only what stands above the plane under the brush (Alt fills hollows instead), and **Lock plane** holds the plane from where the stroke began so one drag cuts one flat facet; **Polish** smooths without rounding creases or corners and without shrinking the shape.
- **Size and strength:** **[** and **]** step the size. Hold **Q** over the model and move: across sets the size, up and down the strength, with the ring and its value beside it, live. Let go of **Q** to keep it; **Escape** or a right click puts it back. It follows where the pointer is, never how hard a pen presses, so a pen works the same as a mouse (hover or drag). **X** mirrors across the middle. **F** frames the model.
- **Hide:** hold **H** and drag to hide a box of the visible surface (**Shift+H** for a lasso); **Ctrl+H** hides what is masked, **Ctrl+Shift+H** what isn't, **Alt+H** shows it all. The **Masking** menu also swaps what's hidden and grows or shrinks the shown part. Hidden clay is out of the view and out of reach of every brush, and a pill on the view says how much is hidden (click it to show all). Each is one undo step, the hiding is saved with the project and kept across subdivision levels, and a remesh shows everything again (undo brings the hiding back).
- **Face sets:** the **Face set** brush (**G**) paints a number on the triangles under it, so a model can be told apart into parts: a patch for the face, one for each horn, one for the rest. They're tinted softly, a colour each, in every lit look (**View > Face sets** turns the tint off; the brush shows it whatever that says). **New set** in the brush panel picks a number nothing uses yet; **Alt** takes triangles out of any set; the sets follow symmetry and stay out of hidden clay. **Right click** a patch to pick its set and get its menu: hide it, isolate it (hide everything else), mask it or mask the rest, grow it or shrink it a ring, or **split it off as an object** of its own, next to this one in the Objects panel (the points along its border are in both, so the two no longer touch; a model with levels loses them, and undo brings them back to the one it was cut from). The **Masking** menu has the same for the set in hand, and makes a new set from what's masked or what's hidden. Each is one undo step, the sets are saved with the project (file version 5) and kept across subdivision levels, and a remesh carries them across.
- **Objects:** a scene holds several objects, each its own mesh with its own mask, hidden triangles, face sets, levels and undo. The panel at the bottom right lists them (it starts folded to the name of the one in hand and opens when there's a second): an eye shows or hides one, **solo** shows only it while the rest turn to ghosts, **lock** keeps every brush and edit off it (each says why it won't), and **ghost** draws it faint and out of the brush's reach, to sculpt against. Click a name to work on that object, double click or right click to rename, delete or duplicate; the last one deleted can be brought back. **Shift+Alt click** on an object in the view makes it the one in hand. **File > Import model** adds an OBJ, STL, glTF or project to the scene; **Export** writes the objects that show (or the soloed ones). A project of several objects is file version 6; older projects open as one object.
- **Undo:** **Ctrl+Z**, redo **Ctrl+Shift+Z**, on the object in hand. **F3** hides the cost line at the bottom.
- **History:** the **History** panel at the foot of the view (click its header to open it) lists your steps, each with a short name, under a scrubber. Drag the scrubber, or click a step, and the model walks there, undoing or redoing step by step as fast as the steps unpack, with the view still turning; a remesh or a new level on the way is rebuilt in the background and sent to the card like a new level. A big step is taken a slice of its points a frame, so a scrub keeps the view turning smoothly; a remesh, a level, a subdivision or a stroke with dynamic topology is named for what made it. **Pin this point** keeps a packed copy of the model's points (about 8 MB for a million points, counted in undo's memory), up to four of them (a new one lets the oldest go), each shown as a diamond on the scrubber and a row below it; **Paint from** picks the one the **History** brush (**T**, under Move and mask) paints back where you brush, with the brush's size, falloff and strength; masked clay stays put. Sculpt on, then brush back what you want of the earlier shape. The brush says why when it can't (nothing pinned, or a remesh or a new level has changed the shape since). Pins last the session, like undo, and aren't saved with the project.
- **Recent files:** **File > Open recent** lists the last ten files you opened or saved, newest first, each with a small picture of the view it was saved with (a project saved by this Barro keeps one inside it; hover a row for a bigger one and its triangle count). A file that has gone is greyed and says so, and stays in case its drive comes back; the cross takes it off the list, and **Clear the list** forgets them all (no file is ever deleted). The list is kept in the config folder (`recent.json`). On Linux a saved project also gets a picture in the desktop's thumbnail cache, so the file manager shows it beside the name.

Pen pressure works on X11 (XInput2) and Wayland.

- **Pen:** the **Pen** button over the view's top right opens the pen check (live pressure, the hardest press so far, which way the pen leans, how many readings a second it sends, and the last four seconds as a line, so a tablet that isn't working shows at once), a pressure curve for **strength** and one for **size** you bend by dragging points, tilt (it turns Clay buildup's square tip and tilts the plane Flatten presses to), the eraser end (it digs, as Alt does) and the **stabiliser**: the brush trails the pen on a string, so a shaky hand still draws a smooth line. It's off until you turn it on, and a pill on the view says when it's on.

## More

- `docs/LESSONS.md`: what Umber taught us about rendering and performance, and what it means here
- `docs/ROADMAP.md`: decisions, architecture and what comes next
- `docs/TESTING.md`: tests, the bench and screenshots

Tasks and questions live on Project Boards: https://project-boards.shanegadsby.com (project
`barro`).

MIT licence.
