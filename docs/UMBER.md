# Barro and Umber

Painting lives in Umber, not in Barro. **File > Send to Umber...** opens the model in Umber with UVs; **Bring back from Umber** lays what you painted on your sculpt.
This is how the two talk, and what Umber could change to make the trip smoother. Nothing here has been changed in Umber's own code.

## How it works today

- **Send.** Barro writes `<Barro's config folder>/umber/<name>/sent/<name>.glb`: the model (or a lighter copy to paint on), its UVs (its own if it's painted, an unwrap made in
  Barro if it has none, which you can untick to unwrap in Umber) and, for a painted model, its maps. Then it runs `umber --send <file> --open`, which hands the file to an
  Umber that's open and starts one that isn't. An Umber that Barro starts is told `UMBER_EXPORT_DIR=<...>/umber/<name>/painted`.
- **Export in Umber.** **Export to Godot** writes `<name>.glb` (Umber lower-cases and tidies the name: `Sphere` comes out as `sphere.glb`) with the painted maps into Umber's export folder. For an Umber Barro started, that is the hand-off's
  `painted` folder. For one that was already open, it's whatever folder Umber has: choose `<...>/umber/<name>/painted` there (Umber asks on the first export, and starts in the
  folder of the model it has open, which is `sent`).
- **Bring it back.** Barro looks in the hand-off folder once a second for a glTF with maps that is newer than the send and has stopped changing, and offers it at the bottom
  of the window. **File > Bring back from Umber...** does the same for a file you pick, from anywhere.
- **Laying it on.** Umber splits points along its seams and may reorder triangles, and a lighter copy has far fewer triangles than the sculpt. So nothing is matched by number:
  each triangle of the sculpt takes its UVs and material from the nearest triangle of Umber's model (its corners placed on that triangle), and the maps are the same pictures.
  It refuses a file whose box isn't the sculpt's. A triangle reads one piece of Umber's UVs (an island: triangles joined by edges with the same UVs on both sides) and each of
  its corners reads where it stands on that piece, so a coarse copy painted in Umber lands true on a fine sculpt, and nothing is read across a seam.
- **Sculpting after the send.** While the sculpt's triangles are still the ones that were sent, the painting is laid on the surface as it was sent, so strokes since then
  don't move it off its place. When Barro changes the triangles (a remesh, a decimate, a level step, a split) while the sculpt is still the surface that was sent
  (no point moved by more than two thousandths of its size), the sent surface moves onto the new triangles with it, so strokes after the step don't smear the painting
  either. If the sculpt had already moved from what Umber painted when the triangles changed, the painting is laid on the sculpt as it stands, and the further it has moved
  the more the painting smears: bring it back before heavy sculpting, or after a smooth model.
- **Blender, the same way** (`50b`): a mesh from Blender keeps its UVs and each face's material in Barro, and a remesh or decimate carries them over the new triangles
  by the same rule, so the reply to Blender has them.

## What Umber could change (for you to decide)

1. **Say where the export goes in the send.** A note or flag such as `umber --send model.glb --open --export-to <folder>` (and the same key in the inbox JSON,
   `{"file": ..., "mode": ..., "export_to": ...}`) would make an Umber that is already open export into the hand-off folder with no folder dialog, so the trip works the
   same whether Umber was open or not.
2. **Name the export.** Today Umber writes `<stem of the model>.glb`. Opened from `sent/<name>.glb` it writes `<name>.glb` beside whatever folder is chosen. If the send also said
   a name for the export (`--export-as <name>-painted`) nothing could be mistaken for what was sent.
3. **Unwrap on open.** `umber --send` of a model with no UVs could unwrap it (its own unwrap is far better than Barro's chart projection), so Barro's **Unwrap it first** box
   would be unneeded. Until then Barro's unwrap only guarantees the model can be painted and exported without a stop at "This model has no UVs yet".
4. **Keep Umber's triangles.** Barro doesn't need Umber to keep the order of points or triangles, but a model that Umber has changed in shape (a remesh, say) lands as the
   nearest surface of the sculpt: if Umber ever edits geometry, a note in the export saying so would let Barro warn.
5. **A "done" signal.** Writing a small `<name>.export.json` after the files (when the export has finished) would let Barro skip waiting for the file to be still for a second and a half.

## Not covered

Emissive, `KHR_materials_clearcoat` and the other extensions, texture transforms, a second UV set and alpha cut-outs are not read from Umber's file, as for any painted glTF
(see **Painted models** in `ROADMAP.md`). A model with more than 8 materials isn't laid on.
