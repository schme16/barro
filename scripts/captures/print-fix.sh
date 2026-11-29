# A print check, then a fix, then the check again: before and after.
#   BARRO_PRINTDEMO=check BARRO_CHECK=thin1+fix=close BARRO_SYM=off BIN=target/release/barro scripts/capture.sh scripts/captures/print-fix.sh
xdotool windowfocus --sync "$WIN" 2>/dev/null || true
N=${NAME:-printfix}
pause ${WAIT:-6}
move 1500 950
shot "${N}_before"
pause ${WAIT2:-10}
shot "${N}_after"
