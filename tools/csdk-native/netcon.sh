#!/usr/bin/env bash
# Send console commands to the engine started by tools.sh and print the console
# output that follows. The socket takes commands but returns nothing, so output is
# read from console.log: everything appended until it stays quiet for QUIET
# seconds (or WAIT seconds pass).
#   netcon.sh [-w WAIT] [-q QUIET] CMD...
set -euo pipefail

STAGE=${CSDK_NATIVE_ROOT:-/mnt/storage/csdk-native}
PORT=${NETCON_PORT:-29009}
LOG="$STAGE/game/citadel/console.log"
wait_s=10
quiet_s=1
while getopts "w:q:" o; do
  case $o in
    w) wait_s=$OPTARG ;;
    q) quiet_s=$OPTARG ;;
    *) exit 2 ;;
  esac
done
shift $((OPTIND - 1))

start=$(stat -c %s "$LOG" 2>/dev/null || echo 0)
exec 3<>"/dev/tcp/127.0.0.1/$PORT"
for cmd in "$@"; do printf '%s\n' "$cmd" >&3; done
exec 3>&-

last=$start
quiet=0
deadline=$((SECONDS + wait_s))
while [ $SECONDS -lt $deadline ]; do
  sleep 0.5
  now=$(stat -c %s "$LOG")
  if [ "$now" -gt "$last" ]; then
    last=$now
    quiet=0
  elif [ "$now" -gt "$start" ]; then
    quiet=$((quiet + 1))
    [ $quiet -ge $((quiet_s * 2)) ] && break
  fi
done
tail -c +$((start + 1)) "$LOG" | tr -d '\r'
