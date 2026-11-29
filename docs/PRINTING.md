# Printing: split, join and the rest worth doing

Barro already checks a model for printing (holes, edges that don't close, flipped parts, thin
walls), splits it along a plane with round or keyed pegs and sockets, and hollows it with drain
holes (tasks 43 and 44). This note looks at what the print tools people use today do on top of
that, and what's worth having in Barro. Each idea is a task on the board, tagged `print`.

## What the slicers already do

- **PrusaSlicer's cut tool** has three kinds of connector. A plug is a pin on one side and a hole
  on the other. A dowel takes a hole out of both sides and makes the pin a separate part to print.
  A snap is a snap-fit on one side with the matching space cut on the other. Plugs come in
  several shapes, depths and turns.
- **Bambu Studio** has the same idea, with a clear rule for tolerance: it shrinks every edge of
  the pin by the amount you give, as hole compensation does. A test kit printed at 0.10 mm found
  frustum plugs and round dowels fit loosely, square and hex dowels fit tightly, and the default
  snap didn't fit at all. So a fit worth trusting needs a test print.
- **Lychee and Meshmixer** hollow a model and add drain holes, round or square, by hand. Prusa
  advises at least two holes, so resin can't be trapped inside.

## Worth doing in Barro

1. **A connector library** (task 95). Beyond round and keyed pegs: dowels printed as their own
   part, snap-fits, square, hex and triangle plugs, frustums that self-align, dovetail slides and
   puzzle keys. Each with its own depth, size and turn.
2. **Fit from the printer, and a test coupon** (task 96). Pick FDM or resin and a nozzle or a
   layer height, and the clearance follows, as a per-edge shrink like Bambu's. One click makes a
   small coupon of pegs at 0.05 mm steps to print once and settle the right number.
3. **Magnet pockets** (task 97). Pick a magnet (3 x 2 mm, 5 x 2 mm and so on) and Barro sinks a
   matching pocket into both cut faces, at the same place, with glue room. The same for a base.
4. **Split to fit the printer** (task 98). Give the build volume and Barro cuts the model into
   parts that fit, keyed, with cuts kept away from thin parts and faces.
5. **Labels on the parts** (task 99). Each part gets its number or name sunk into its cut face,
   so a kit goes together the right way.
6. **Bases and plinths** (task 100). Round, oval, square and hex miniature bases (25, 28, 32,
   40 mm and so on) with a bevel and a rim label, with the figure sunk into it a set depth.
7. **Ready for the plate** (task 101). Lay each part on its cut face, arrange them on the build
   plate, and export one plate per file.
8. **Overhangs and orientation** (task 102). For FDM, a heat tint of overhangs past an angle and
   a suggested turn of the part. For resin, islands (bits that start mid-air) and suction cups
   (cavities that seal against the screen).
9. **Joints for figures that move** (task 103). Ball joints and hinges with a printed-in-place gap,
   cut into a posed figure (the skeleton from task 46 gives the joint places).
10. **Drain hole suggestions** (task 91, already on the board). Find the enclosed cavities and their
    lowest points after hollowing, and suggest at least two holes for each.

## What is built

Tasks 95 to 100 are in the **Print** menu. **Cut and key** has the connector library, fit from the printer with a test coupon, magnet pockets
(also for a base's underside) and **Labels** (a number in each cut face, or text in a flat underside). Dovetails and puzzle keys are slides along
the face; a snap-fit is a ridge on a round peg with a slit down its middle, so it flexes on any size, and a first print is worth the coupon.
Dowels lie on their sides beside the model, ready for a plate. **Split to fit** takes a printer or a build volume and plans the cuts before making
them, shown on the model as tinted, numbered parts; the cuts keep off thin parts and the borders of face sets, each is keyed, and each part is
numbered. **Plate** lays each part on its cut face (or its largest flat face, or one you pick), arranges them on your printer's plate with a gap, and exports a file for each plate. **Base** gives a figure a round, oval, square or hex base with a bevel and a label, the figure sunk into it or on a peg. See
`docs/ROADMAP.md` for how each is made.

Task 103 is in the same panel, under **Joints that move**: a ball joint or a hinge with a gap the printer's clearance sets (less a **Tighter by** setting for friction), cut where you put the plane, at the skeleton's lit joint or at all its limb joints, as objects ready to print in place. For FDM nothing inside the joint overhangs more than 45 degrees; print with the socket's opening towards the bed.

Tasks 91, 101 and 102 are in too: **Hollow** finds each cavity nothing reaches and suggests a drain at its lowest place and a vent at its highest, to accept, move and drill; the **Print check** panel has **How it stands**, with overhangs painted and a better way up for FDM, and islands and suction cups for resin; and **Print > Plate** is the plate layout above.

A cavity that has one hole already (hollowed with a drain, or drilled once) still gets what it lacks: **Find cavities** finds it by a ray along each triangle's normal (inside a cavity it hits the far wall, on the skin it goes free), counts its mouths, and suggests a vent when it has only a drain (or a drain when it has only a vent), so every cavity ends with at least two openings. The islands and cups are looked at in the layers of the printer chosen under **Fit to the printer** (a resin printer's own layer height) on a grid a quarter as fine as a layer is thick (0.1 to 0.4 mm); a model too big for that many cells is looked at in coarser layers and grid in the same proportion, and the panel says which it used. A joint cut at a shoulder with the arm against the body says so: the cut face is wide and hardly turns, so pose the arm out first.

## Order

The connector library, fit and coupon, and magnet pockets are small and build straight on task 44,
so they come first. Split to fit, labels and bases next. Plate layout, overhangs and joints are
larger and come last.

## Sources

- [PrusaSlicer cut tool](https://help.prusa3d.com/article/cut-tool_1779)
- [Bambu Studio forum: the cut menu's size, depth and tolerance](https://forum.bambulab.com/t/cut-menu-in-studio/152029)
- [MakerWorld: a cut connector tolerance test kit](https://makerworld.com/models/2422160)
- [Prusa: hollowing and drain holes](https://help.prusa3d.com/en/article/hollowing_117285)
- [Formlabs: hollowing in Meshmixer and PreForm](https://formlabs.com/blog/how-to-hollow-out-3d-models/)
- [Lychee Slicer: hollowing](https://sites.google.com/mango3d.io/lycheesliceredu/hollowing)
