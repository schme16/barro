# Eight of the library's tips, each picked in the Tips and stamps panel (opened and searched for by name) and dabbed on the sphere.
# BARRO_LEVEL=8 BARRO_SYM=off BARRO_LOOK=clay BIN=target/release/barro OUT=<dir> scripts/capture.sh scripts/captures/tips-textures.sh
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 1
# Closer in, so the stamps are big enough on the screen to read.
move 800 525
for i in 1 2 3; do xdotool click 4; sleep 0.3; done
pause 0.6
click 361 786
pause 1
shot textures_panel

# Name to search for, and where on the sphere to lay it.
dab_tip() {
    click 395 429
    xdotool key ctrl+a; xdotool type --delay 40 "$1"; sleep 0.5
    click 238 537
    # A third word, alt, digs the tip in instead of building it up (pores and cracks are pits).
    if [ "${4:-}" = alt ]; then xdotool keydown alt; fi
    for i in 1 2 3 4 5 6 7; do click "$2" "$3"; done
    if [ "${4:-}" = alt ]; then xdotool keyup alt; fi
}
dab_tip pores 605 450 alt
dab_tip cracks 735 450 alt
dab_tip cobbles 865 450
dab_tip wrinkles 995 450
dab_tip weave 605 600
dab_tip "fish scales" 735 600
dab_tip "rivet row" 865 600
dab_tip "wood grain" 995 600
move 800 800
pause 1
shot textures
true
