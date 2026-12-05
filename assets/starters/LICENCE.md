# Where the starter figures come from

The people, the head and the hand come from Blender's Human Base Meshes (the first sections). The dog, cat and bird come from three other CC0 models (the last section).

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


# The animals: dog, cat and bird

The dog and the bird are CC0 models (public domain dedication, no credit needed; credited here anyway). The **cat is not CC0: it is CC BY 4.0, which
needs the author credited** (commercial use is allowed). Barro says so where the cat is used: in its tooltip under **File > New > Starter figures**,
and on the **Help > Credits** page. The dog and the bird were checked on the page they are offered from, on 29 November 2026.

| Starter | Model | Author | Source | Licence on that page |
| --- | --- | --- | --- | --- |
| Dog (**dog.bstr**) | Husky, from the **Ultimate Animated Animals** pack (September 2021; the pack page says July 2021) | Quaternius | https://poly.pizza/m/wcWiuEqwzq (the pack: https://quaternius.com/packs/ultimateanimatedanimals.html) | "Public Domain (CC0)" on the Poly Pizza page, linked to https://creativecommons.org/publicdomain/zero/1.0/; the Quaternius pack page says the pack is CC0, free for personal and commercial projects |
| Cat (**cat.bstr**) | **"Cat 3D Model (FREE)"**, a standing cat, 70,576 faces, published 7 November 2022 | **Empire** (@empire2ofearth) | https://sketchfab.com/3d-models/cat-3d-model-free-0db8c53b5b3d474b8a7c90e2350994f6 | **CC BY 4.0** (http://creativecommons.org/licenses/by/4.0/): "Author must be credited. Commercial use is allowed." (Sketchfab's API says the same) |
| Bird (**bird.bstr**) | Bird, a round crested bird in the Tiny Treats style (September 2024) | Isa Lousberg | https://poly.pizza/m/5gurZ5QVlE | "Public Domain (CC0)" on the Poly Pizza page, linked to https://creativecommons.org/publicdomain/zero/1.0/ |

The files we read (sha256 of each):

- `husky.glb`, from https://static.poly.pizza/611d25c7-430f-4bb5-ab2c-d8f5f3cb9712.glb: `a1e107ec4c2c62ce8cad86f750a7f6f9f2065c691dc6f88fce39667d3f4877eb`
- `cat.zip`, the download Sketchfab gives a signed-in account for the cat (it holds `source/cat.fbx` and `textures/Cat_diffuse.jpeg`): `e721ae14962a45a50da5e50f64fd692703a57aeb186bd75f131446fc85c2a9a5`. Only `source/cat.fbx` is read (its own sha256 is `767b3b9f245bd850aee174f8b735978a4a7ff097e2172d9c497ef4569e010fe4`); the texture isn't used, since the starters are plain clay. Neither the zip nor the FBX is kept in this repository: `make_animals.sh` checks the zip's hash before it reads it, and the author's page above is where to get it again.
- `bird.glb`, from https://static.poly.pizza/763a1dfd-89a7-4d91-8363-0f906d1b1ed8.glb: `0c1efa265d9ce6ee0c56d7725c942aeceaac2d795742f8bc83a1b7c8bdbf9ce3`

Poly Pizza is a mirror that lists a model's maker and licence beside it; the dog and the bird are read from there. Quaternius's own page (it only
names the licence for the pack, and hides its download behind a button) is why the dog's line says both. Sketchfab only gives a download to a
signed-in account, so the cat's zip was downloaded by hand, and its licence read from Sketchfab's API for the model (CC BY 4.0, with that line).

## The cat's attribution

The credit the licence asks for, as it is shown in the app and the README:

> "Cat 3D Model (FREE)" by Empire (@empire2ofearth), https://sketchfab.com/3d-models/cat-3d-model-free-0db8c53b5b3d474b8a7c90e2350994f6, licensed under CC BY 4.0 (http://creativecommons.org/licenses/by/4.0/).

**What was changed** (CC BY asks for this too): the cat is read as it comes (one closed skin of 35,288 quads, 70,576 triangles, no smoothing added),
turned to Barro's axes (y up, nose to +Z), cut on the middle plane and mirrored so both sides are the same to the last digit, scaled to a real size
(a 46 cm body, 71 cm with the tail), sat in the middle of the scene, given four face sets by where each part is (head, torso, legs, tail; the model
has no rig), and packed. Nothing else about the shape was touched, and the texture was left out. Because it is changed, the Barro cat isn't the
author's own model and carries no endorsement from them.

## What we did to the others

The husky is smoothed three levels (Catmull-Clark: the low-poly model's flat faces go round), and the bird, whose body, wings,
feet, beak, crest and tail are loose shells that cross each other, is smoothed two levels and rebuilt as one skin (a voxel remesh of 4 mm, then a little
smoothing), so it is closed. All three are then welded, turned to Barro's axes (y up, nose to +Z), cut on the middle plane and mirrored so both sides are
the same to the last digit, sat in the middle of the scene, given face sets (the dog by its rig's bone names, the cat by its shape and the bird by its
shells), sized (the dog 95 cm nose to tail, the cat 71 cm nose to the tip of its tail, the bird 20 cm) and packed. The dog's ears, eyes and nose keep what
the low-poly model gave them. `scripts/starters/make_animals.sh` does it all, from the husky, the cat's zip and the bird, and gives the same three files
byte for byte.

The dog and cat have a head, torso, legs and tail; the bird a head, torso, wings, legs and tail.
