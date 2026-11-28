# Opening a big project (5.2 million triangles) while the window is up: the old model goes, and the new one comes
# to the card a slice a frame. Run with SETTLE=0 and the file (write one with the `write_a_sphere_project` test, see docs/TESTING.md):
#   SETTLE=0 scripts/capture.sh scripts/captures/open-stream.sh sphere9.barro
# and again with BARRO_NO_STREAM=1 for how it was (all of it in one frame, the old model on screen until then).
record open_video
pause 6
stop_record
shot open_after
