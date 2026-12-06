# Rig it on a many-limbed animal: a joint in the body and a chain down every limb. Write the test animals first
# (cargo test --release write_animals -- --ignored), then for each of spider, octopus and starfish:
#   NAME=spider BARRO_TOOL=rig BARRO_RIGIT=1 BARRO_RIGBONES=1 BIN=target/release/barro scripts/capture.sh scripts/captures/rigspider.sh target/rigs/spider.obj
# LIMB="x y" and TO="x y" drag a limb (for 1600 x 1000).
pause 6
shot rig${NAME:-spider}_0_rigged
if [ -n "${LIMB:-}" ]; then
    drag ${LIMB} ${TO} 40
    pause 2
    shot rig${NAME:-spider}_1_posed
fi
