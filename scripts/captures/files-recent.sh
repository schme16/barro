# File > Open recent, over a config folder that already lists some files (a recent.json beside the project files it names).
#   BARRO_CONFIG_DIR=<folder with recent.json> BIN=target/release/barro scripts/capture.sh scripts/captures/files-recent.sh
# Positions are for 1600 x 1000.
pause 2
click 86 26
pause 0.6
move 120 99
pause 1.2
shot recent-menu
move 400 103
pause 1.5
shot recent-hover
move 400 236
pause 1.5
shot recent-hover-missing
move 400 187
pause 1.5
shot recent-hover-plain
