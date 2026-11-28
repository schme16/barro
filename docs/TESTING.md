# Testing, benches and captures

## Unit tests

```bash
cargo test --release
```

The mesh (closed, paged, tight pages, picking, normals), the brushes (Draw builds out and undo
puts it back, inverted Draw digs, Smooth takes out a spike), the camera and the pen curve, the file formats (a `.barro` round trip, a cut-short or flipped
file refused, a newer version named, OBJ, STL and glTF in and out, welding, atomic writes,
the autosave timing and the recovery list). `cargo test --release timing -- --ignored
--nocapture` times saving and opening at 330 thousand, 1.3 and 5.2 million triangles. None
of these need a GPU, so they run anywhere. When GPU tests arrive, run them with
`--test-threads=1`: in parallel on a busy GPU they fail in dozens (Umber's experience).

GitHub runs the same command on every push and pull request (`.github/workflows/test.yml`), on a
runner with no GPU. How releases are built is in `docs/RELEASING.md`.

## The bench

```bash
cargo build --release
BARRO_BENCH=8 WGPU_BACKEND=vulkan xvfb-run -a -s "-screen 0 1600x1000x24" ./target/release/barro
```

It starts a sphere at that level (7 is 330 thousand triangles, 8 is 1.3 million, 9 is 5.2
million), sculpts five strokes through the real input path, prints the median, p95 and worst of
the frame, brush and normals times and how much went to the GPU, then closes. Check
`nvidia-smi` first: a game running beside it skews everything. Compare runs taken back to back.

The bench also prints **draw ms**: how long the card took to draw the view, waited for after each
draw (only while benching, since waiting stalls the frame). That's the number to read for anything
you add to the shader. `BARRO_LOOK=<look>[+wire]` opens in a look (`studio`, `terracotta`,
`chavant`, `clay`, `ceramic`, `wax`, `zebra`, `silhouette`), so each can be benched and captured;
`BARRO_LEVEL=<n>` opens a plain window at that detail (the bench uses its own).

Under Xvfb frames never come faster than about 32 ms (that's the hidden display's presenting),
so read the brush and normals times there, not the frame rate.

## Captures

Every screenshot, recording and scripted click runs on a hidden X display, never on the desktop
someone is working at.

```bash
cargo build
scripts/capture.sh scripts/captures/start.sh
```

`capture.sh` starts Xvfb at 1600 x 1000 and runs the steps file with `move`, `click`, `drag`,
`key`, `pause`, `shot NAME` and `record NAME` / `stop_record`. Output goes to `target/captures/`
(or `$OUT`). The log's `GPU:` line should name the real card; llvmpipe or lavapipe means it
didn't use the GPU. Use `BIN=target/release/barro` for anything that has to keep up with the
pointer.

`scripts/captures/mask.sh` shows the mask: Ctrl+drag paints it, then a Draw stroke crosses it.
`cargo test --release timing -- --ignored --nocapture` times each mask operation on a 5.2 million
triangle sphere (`BARRO_BENCH=8` for a smaller one).
