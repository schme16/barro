#!/bin/bash
# Makes assets/starters/dog.bstr, cat.bstr and bird.bstr from three CC0 models (see assets/starters/LICENCE.md for where to get each one and
# what it says). Downloads are untrusted data: keep them in a directory of their own, away from these scripts; nothing here runs from inside it.
#
#   scripts/starters/make_animals.sh /path/to/blender husky.glb concrete_cat_statue_1k.gltf bird.glb [work dir]
#
# (husky.glb: Quaternius's Husky; the .gltf needs its .bin beside it: Poly Haven's Concrete Cat Statue; bird.glb: Isa Lousberg's Bird.)
# Blender runs in the background (bl_animal_export.py: weld, smooth, subdivide, and for the bird rebuild its loose shells as one skin); the
# rest is plain numpy (build_animals.py: Barro's axes, cut on the middle plane and mirrored, face sets by part, real size, packed).
set -euo pipefail
BLENDER=$(realpath "$1"); DOG=$(realpath "$2"); CAT=$(realpath "$3"); BIRD=$(realpath "$4"); WORK=${5:-$(mktemp -d)}
HERE=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$WORK/raw" "$WORK/out"
cd "$WORK"
run() { "$BLENDER" -b --factory-startup --disable-autoexec -noaudio --python "$HERE/bl_animal_export.py" -- "$@"; }
#   file       out                voxel  levels  smooth  levels first
run "$DOG"  "$WORK/raw/dog.npz"  0      3       0       0
run "$CAT"  "$WORK/raw/cat.npz"  0      1       0       0
run "$BIRD" "$WORK/raw/bird.npz" 0.004  0       4       2
python3 -I "$HERE/build_animals.py" "$WORK/raw" "$WORK/out"
echo "the .bstr files are in $WORK/out: copy them to assets/starters/"
