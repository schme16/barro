# Plays a recipe (docs/RECIPES.md) on the hidden display and waits for it to finish, with a picture of the window every few seconds.
# Barro is started by capture.sh with the recipe on its command line, and closes itself when the last step is done (or exits 1 at the first that fails).
#   BIN=target/release/barro OUT=target/recipes scripts/capture.sh scripts/captures/recipe.sh --recipe scripts/recipes/example.json
# EVERY=<seconds> sets how often it takes a picture (default 5), LIMIT=<seconds> how long it waits for the run to end (default 900).
# The pictures are $OUT/recipe_<n>.png (and recipe_end.png if it gave up waiting); the lines the run prints are in $OUT/barro.log, and are shown at the end.
# Exits with Barro's own exit code, so a failed recipe fails the capture.
EVERY=${EVERY:-5}
LIMIT=${LIMIT:-900}
n=0
waited=0
while kill -0 "$APP" 2>/dev/null; do
    if [ "$waited" -ge "$LIMIT" ]; then
        echo "the recipe didn't finish in $LIMIT s" >&2
        shot recipe_end >/dev/null
        grep '^recipe' "$OUT/barro.log" >&2 || true
        exit 1
    fi
    sleep "$EVERY"
    waited=$((waited + EVERY))
    kill -0 "$APP" 2>/dev/null || break
    n=$((n + 1))
    shot "recipe_$n" >/dev/null
done
status=0
wait "$APP" || status=$?
APP=""
grep '^recipe' "$OUT/barro.log" || true
exit "$status"
