# Falloff: the same Draw strokes, three passes along one line, with the falloff the run was started with
# (BARRO_FALLOFF=smooth|sphere|linear|sharp|flat), and the brush ring resting at the end of it. Run it once
# for each shape, with PFX naming the shots:
#
#   for f in smooth sphere linear sharp flat; do
#     BARRO_FALLOFF=$f PFX=$f BARRO_LEVEL=7 BARRO_SYM=off BARRO_LOOK=clay OUT=target/captures/falloff \
#       scripts/capture.sh scripts/captures/falloff.sh
#   done
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
PFX=${PFX:-falloff}
key 1
# A bigger brush, so the shape of the fade shows.
for i in $(seq 1 3); do key bracketright; done
for pass in 1 2 3 4; do drag 710 520 880 520 30; done
move 880 520; pause 0.5
shot ${PFX}
true
