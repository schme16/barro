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
- **Brushes:** the panel at the top left of the view lists them in groups (Build, Shape, Carve, Move and mask); click one, or press its key. **1** to **9** and **0** are the ten you reach for most (Draw 1, Clay 2, Clay buildup 3, Inflate 4, Smooth 5, Flatten 6, Pinch 7, Grab 8, Dam standard 9, Mask 0); the rest have a letter that says their name (Crease is **C**, Scrape **R**, Polish **P**), and each key shows beside its brush and in its hover words. Click the panel's header to fold it down to the brush in hand. Clay lays a layer and stops however often you go over it; Clay buildup lays strips with a square, soft tip that turns with your stroke, and each new stroke adds a layer. Dam standard cuts a channel along your stroke with a lip either side (eyelids, lips, scars, folds); Crease cuts a sharp line; Alt raises either one instead. Both wait for a little travel to know which way you're going, and masked clay stays put. **Scrape** planes off only what stands above the plane under the brush (Alt fills hollows instead), and **Lock plane** holds the plane from where the stroke began so one drag cuts one flat facet; **Polish** smooths without rounding creases or corners and without shrinking the shape.
- **Size and strength:** **[** and **]** step the size. Hold **Q** over the model and move: across sets the size, up and down the strength, with the ring and its value beside it, live. Let go of **Q** to keep it; **Escape** or a right click puts it back. It follows where the pointer is, never how hard a pen presses, so a pen works the same as a mouse (hover or drag). **X** mirrors across the middle. **F** frames the model.
- **Hide:** hold **H** and drag to hide a box of the visible surface (**Shift+H** for a lasso); **Ctrl+H** hides what is masked, **Ctrl+Shift+H** what isn't, **Alt+H** shows it all. The **Masking** menu also swaps what's hidden and grows or shrinks the shown part. Hidden clay is out of the view and out of reach of every brush, and a pill on the view says how much is hidden (click it to show all). Each is one undo step, the hiding is saved with the project and kept across subdivision levels, and a remesh shows everything again (undo brings the hiding back).
- **Undo:** **Ctrl+Z**, redo **Ctrl+Shift+Z**. **F3** hides the cost line at the bottom.

Pen pressure works on X11 (XInput2) and Wayland.

- **Pen:** the **Pen** button over the view's top right opens the pen check (live pressure, the hardest press so far, which way the pen leans, how many readings a second it sends, and the last four seconds as a line, so a tablet that isn't working shows at once), a pressure curve for **strength** and one for **size** you bend by dragging points, tilt (it turns Clay buildup's square tip and tilts the plane Flatten presses to), the eraser end (it digs, as Alt does) and the **stabiliser**: the brush trails the pen on a string, so a shaky hand still draws a smooth line. It's off until you turn it on, and a pill on the view says when it's on.

## More

- `docs/LESSONS.md`: what Umber taught us about rendering and performance, and what it means here
- `docs/ROADMAP.md`: decisions, architecture and what comes next
- `docs/TESTING.md`: tests, the bench and screenshots

Tasks and questions live on Project Boards: https://project-boards.shanegadsby.com (project
`barro`).

MIT licence.
