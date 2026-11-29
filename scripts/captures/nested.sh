# Nested folders in the Objects panel. Make each project with
#   BARRO_WRITE_SCENE_NEST=open|inner|outer|ghost BARRO_WRITE_SCENE=/tmp/nest_open.barro BARRO_BENCH=5 cargo test --release write_a_scene_project -- --ignored
# and give one as the argument: BARRO_SYM=off BIN=target/release/barro OUT=/tmp/nest scripts/capture.sh scripts/captures/nested.sh /tmp/nest_open.barro
# It takes one shot of the panel with the project's own state: Snowman holding Head, Hat and Arms (which holds two arms), then Button loose.
# `inner` has Arms closed, `outer` has Snowman closed, `ghost` has Arms ghosted.
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
pause 3
move 700 300
shot nested
