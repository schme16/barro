# The update question, the download and the restart prompt, against scripts/mock-release.py:
#   scripts/mock-release.py --rate 6 &
#   BARRO_UPDATE_URL=http://127.0.0.1:8765/latest BARRO_UPDATE_TARGET=/tmp/barro-copy scripts/capture.sh scripts/captures/update.sh
# The first check runs five seconds after the window opens, so the question is up by 8 seconds.
pause 8
shot update-ask
record update-flow
click 1248 321
pause 1
shot update-downloading
pause 1.5
shot update-downloading-later
pause 4
shot update-ready
pause 1
click 87 26
pause 1
shot update-file-menu
stop_record
