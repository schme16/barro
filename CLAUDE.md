# Barro

Digital sculpting (Rust, wgpu, egui), Umber's sister app. Before touching anything that runs
every frame, uses the GPU or holds memory, read `docs/LESSONS.md`: it's what Umber learned the
hard way, with numbers.

- Tasks and hand-offs: Project Boards, project `barro`. `pb ensure`, `pb rules`, `pb inbox` at the
  start of every session.
- Measure frame cost when adding GPU or per-frame work: `BARRO_BENCH=<level>` (see
  `docs/TESTING.md`), before and after, back to back.
- Screenshots and video only through `scripts/capture.sh` on a hidden display.
- Code is hand-formatted with long lines, like Umber's: don't run `cargo fmt`.
- No em dashes, British spelling, in code comments and docs alike.
