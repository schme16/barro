# Sculpt, wait for the recovery copy, and let the capture end the app without a clean close (as a crash would).
#   BARRO_AUTOSAVE_SECS=2 BARRO_RECOVERY_DIR=<dir> scripts/capture.sh scripts/captures/files-crash.sh
drag 600 450 1000 520 30
pause 5
shot crash-sculpted
