# Snake hook pulls, with TAPER=1 setting Taper to 100% in the Falloff popover first. Positions are for a 1600 x 1000 screen.
#   PFX=taper TAPER=1 BARRO_TOOL=snake-hook BARRO_DYNTOPO=40 BARRO_LEVEL=5 BARRO_SYM=off BIN=target/release/barro scripts/capture.sh scripts/captures/snake-taper.sh
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
PFX=${PFX:-snake}
pause 2
if [ -n "${TAPER:-}" ]; then click 780 71; pause 0.6; drag 743 424 860 424 10; pause 0.4; shot ${PFX}_pop; click 780 71; pause 0.5; fi
drag 800 420 800 150 70
pause 0.5
drag 980 520 1380 430 70
pause 0.5
drag 640 580 300 720 70
pause 0.8
move 1500 950
pause 0.5
shot ${PFX}_done
