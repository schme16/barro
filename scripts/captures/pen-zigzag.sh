# A fast zigzag the way a pen reports it: the bench plays 16 samples a frame, each with its own
# position and pressure (pressure swells and eases along each leg), then the window stays open.
# A small, gentle brush with the mirror off shows the path itself. Run it with the bench's own
# switches so the stroke starts once the brush is set and recording has begun:
#   BARRO_BENCH=7 BARRO_BENCH_FAST_ONLY=1 BARRO_BENCH_FAST_STROKES=1 BARRO_BENCH_KEEP=1 \
#     BARRO_BENCH_WARM_UP=260 BARRO_BENCH_LEG_FRAMES=4 SETTLE=0 BIN=target/release/barro \
#     scripts/capture.sh scripts/captures/pen-zigzag.sh
# BARRO_BENCH_LEG_FRAMES is how many frames a leg takes (1 is the bench's own, a leg a frame).
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
key x
# A smaller brush.
drag 800 25 755 25 5
record zigzag_video
# The bench prints its report when the strokes are over.
for _ in $(seq 1 240); do grep -q 'fast zigzags' "$OUT/barro.log" && break; sleep 0.5; done
pause 1
shot zigzag
stop_record
