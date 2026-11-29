# Where the starter figures come from

The man, the woman, the stylised man and woman, the child, the head and the hand (the `.bstr` files here) are made from Blender's
**Human Base Meshes** asset bundle. They are CC0: public domain, no credit needed, free to use and change for anything. Barro credits the
makers anyway, because they earned it.

- **Source:** the Human Base Meshes bundle, version **1.4.1** (released January 2026), by the Blender Studio and the Blender community.
- **Download:** https://mirror.blender.org/demo/asset-bundles/human-base-meshes/human-base-meshes-bundle-v1.4.1.zip (the same file the
  Demo Files page at https://www.blender.org/download/demo-files/ links to). Its sha256 is
  `811f43accbb31a88266d932f8f5563b2d13586fca0ba2693aad1f5fe582b3515` (50,643,039 bytes); the one file we read is `human_base_meshes_bundle.blend`.
- **About it:** https://developer.blender.org/docs/features/asset_system/asset_bundles/human_base_meshes/
- **Licence:** Creative Commons Zero (CC0 1.0), https://creativecommons.org/publicdomain/zero/1.0/

## How we know it's CC0

Each asset in the bundle carries its own licence and author. Read from the .blend itself with Blender 5.1 (`asset_data.license`), every
one we used says `CC0`:

| Asset in the bundle | Author (as recorded in the file) | Licence | Becomes |
| --- | --- | --- | --- |
| Body Male - Realistic | Dan Ulrich | CC0 | Male |
| Body Female - Realistic | Dan Ulrich | CC0 | Female |
| Body Male - Stylized | Julien Kaspar (based on the open source character "Snow") | CC0 | Male, stylised; Child |
| Body Female - Stylized | Julien Kaspar (based on the open source character "Rain") | CC0 | Female, stylised |
| Head (Sculpting) - Realistic | Dan Ulrich | CC0 | Head |
| Hand - Realistic | Dan Ulrich | CC0 | Hand |

The bundle's Demo Files page is described as CC0 by Blender (and by CG Channel's write-up,
https://www.cgchannel.com/2023/06/download-blender-studios-free-human-base-meshes/: "available free under a Creative Commons CC0 licence").
blender.org refuses automated downloads of that page (it answers 403), so the licence text above is what the files themselves say, not a copy of the
page. The developer documentation's own footer ("CC-BY-SA 4.0 unless otherwise noted") is the licence of the documentation text, not of the models.

## What we did to them

Nothing a licence needs us to say, but so nobody has to guess: the meshes are Blender's evaluated models (multires and subdivision applied:
the realistic bodies at level 2, the stylised bodies and the head one level up, the hand two), welded, cut on the middle plane and mirrored so
both sides are the same to the last digit (the head and the bodies; the hand is one hand), their eyeballs joined in as their own shells, turned
to Barro's axes (y up, facing +Z), scaled to a real size (man 180 cm, woman 168 cm), sat in the middle of the scene, given face sets by part,
and packed (`src/starterfile.rs` reads the format). The **Child** is the stylised man with a bigger head and a rounder body: the bundle has no child.

The dog, cat and bird are not from here: they are still made in code (`src/starters.rs`), until a CC0 animal turns up.
