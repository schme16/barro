# A model, as it is and in wireframe, for comparing decimated copies (see `decimate_models` in src/decimate.rs, which writes them):
#   scripts/capture.sh scripts/captures/decimate.sh original.obj        (OUT=<dir> NAME=<prefix> to name the shots)
# With MENU=1 it opens the Remesh menu on the model instead and shoots the Decimate section; with DO=1 it decimates from the menu (the
# pill while it works, the result solid and in wireframe) and undoes it.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 2
if [ -n "${DO:-}" ]; then
    # Decimate from the menu, with what's there, then undo it.
    shot "${NAME:-model}_before"
    [ -n "${RECORD:-}" ] && record "${NAME:-model}_video"
    click 392 25
    pause 0.6
    click 421 369
    pause 0.3
    shot "${NAME:-model}_working"
    # Turn the model while it works: the view stays live.
    drag 1000 800 1250 800 25
    drag 1250 800 900 800 25
    pause 6
    shot "${NAME:-model}_after"
    key w
    pause 0.8
    shot "${NAME:-model}_after_wire"
    key w
    key ctrl+z
    pause 6
    shot "${NAME:-model}_undone"
    [ -n "${RECORD:-}" ] && stop_record
elif [ -n "${MENU:-}" ]; then
    click 392 25
    pause 1
    shot "${NAME:-model}_menu"
else
    shot "${NAME:-model}_solid"
    key w
    pause 0.8
    shot "${NAME:-model}_wire"
fi
