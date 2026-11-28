# The brush ring with a falloff or a tip, and the Falloff and tip panel unfolded. Start it with BARRO_FALLOFF and/or
# BARRO_TIP set (see falloff.sh and tips.sh); PFX names the shots. The ring rests on the clay first, then the panel
# under the brush panel is opened and shot.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
PFX=${PFX:-shapering}
key 1
for i in $(seq 1 3); do key bracketright; done
move 800 520; pause 0.6
shot ${PFX}_ring
click 107 767
move 800 520; pause 0.5
shot ${PFX}_panel
true
