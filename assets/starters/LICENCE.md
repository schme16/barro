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

Three more CC0 models (public domain dedication, no credit needed; credited here anyway). Each was checked on the page it is offered from, on 29 November 2026.

| Starter | Model | Author | Source | Licence on that page |
| --- | --- | --- | --- | --- |
| Dog (**dog.bstr**) | Husky, from the **Ultimate Animated Animals** pack (September 2021; the pack page says July 2021) | Quaternius | https://poly.pizza/m/wcWiuEqwzq (the pack: https://quaternius.com/packs/ultimateanimatedanimals.html) | "Public Domain (CC0)" on the Poly Pizza page, linked to https://creativecommons.org/publicdomain/zero/1.0/; the Quaternius pack page says the pack is CC0, free for personal and commercial projects |
| Cat (**cat.bstr**) | Concrete Cat Statue, a scanned and cleaned seated statue, 12 thousand triangles, glTF 1k | Rico Cilliers (guidance) and Riley Queen | https://polyhaven.com/a/concrete_cat_statue | "CC0" on the model's page; Poly Haven licenses every asset as CC0 (https://polyhaven.com/license) |
| Bird (**bird.bstr**) | Bird, a round crested bird in the Tiny Treats style (September 2024) | Isa Lousberg | https://poly.pizza/m/5gurZ5QVlE | "Public Domain (CC0)" on the Poly Pizza page, linked to https://creativecommons.org/publicdomain/zero/1.0/ |

The files we read (the first two are what the pages' download links give; sha256 of each):

- `husky.glb`, from https://static.poly.pizza/611d25c7-430f-4bb5-ab2c-d8f5f3cb9712.glb: `a1e107ec4c2c62ce8cad86f750a7f6f9f2065c691dc6f88fce39667d3f4877eb`
- `concrete_cat_statue_1k.gltf`, from https://dl.polyhaven.org/file/ph-assets/Models/gltf/1k/concrete_cat_statue/concrete_cat_statue_1k.gltf: `898110387c632808e6c6ffe818f48eaf32fcf1c8817de939bef428abb659e813`, and its `concrete_cat_statue.bin` (from `.../gltf/8k/concrete_cat_statue/concrete_cat_statue.bin`): `489d9c3b5d8c3b8a606865f7fef002ac8535f883393696b448c1bd78a5a6a612`. Only the shape is used, not the textures.
- `bird.glb`, from https://static.poly.pizza/763a1dfd-89a7-4d91-8363-0f906d1b1ed8.glb: `0c1efa265d9ce6ee0c56d7725c942aeceaac2d795742f8bc83a1b7c8bdbf9ce3`

Poly Pizza is a mirror that lists a model's maker and licence beside it; the dog and the bird are read from there. Quaternius's own page (it only
names the licence for the pack, and hides its download behind a button) is why the dog's line says both. The Poly Haven cat is from its own site.

## What we did to them

The husky is smoothed three levels (Catmull-Clark: the low-poly model's flat faces go round), the statue one level, and the bird, whose body, wings,
feet, beak, crest and tail are loose shells that cross each other, is smoothed two levels and rebuilt as one skin (a voxel remesh of 4 mm, then a little
smoothing), so it is closed. All three are then welded, turned to Barro's axes (y up, nose to +Z), cut on the middle plane and mirrored so both sides are
the same to the last digit, sat in the middle of the scene, given face sets (the dog by its rig's bone names, the cat by its shape and the bird by its
shells), sized (the dog 95 cm nose to tail, the cat 28 cm tall as Poly Haven made it, the bird 20 cm) and packed. The dog's ears, eyes and nose keep what
the low-poly model gave them; the statue cat sits on its base slab. `scripts/starters/make_animals.sh` does it all.

The dog and cat have a head, torso, legs and tail; the bird a head, torso, wings, legs and tail. The cat's tail is the lower back of the statue (the model
shows no separate tail).
