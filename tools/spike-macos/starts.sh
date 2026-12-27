#!/bin/sh
# starts.sh APP TIMES [--env NAME=VALUE ...]: docs/spike-macos.md. Does every
# page of the player run, every time it is started? Once in run 8, on macOS 15,
# Main's never did. A page that ran has asked the engine where it is
# (spike-hello). For one that has not: what its process is waiting in, who has
# that file open, and whether it comes back when its process is ended.
app=$1
times=$2
shift 2
data="$HOME/Library/Application Support/dev.paperhurts.hurricane-party"
short=0
i=0
asked() { grep -oE 'spike-hello [a-z]*|spike-page library Finished' "$log" | sed 's/page //' | cut -d' ' -f2 | sort -u | paste -sd' ' -; }
while [ $i -lt "$times" ]; do
  i=$((i + 1))
  log="$PWD/shots/start-$i.log"
  : > "$log"
  open -n --stdout "$log" --stderr "$log" "$@" "$app"
  t=0
  while [ $t -lt 40 ] && [ "$(asked | wc -w)" -lt 4 ]; do t=$((t + 1)); sleep 0.25; done
  if [ $t -ge 40 ]; then
    short=$((short + 1))
    echo "start $i: after 10 s only these pages run: $(asked)"
    screencapture -x "shots/start-$i.png"
    pids=$(pgrep -f com.apple.WebKit.WebContent)
    for p in $pids; do sample "$p" 1 -file "shots/start-$i.$p.sample.txt" > /dev/null 2>&1 & done
    wait
    stuck=$(grep -l open_data_file "shots/start-$i".*.sample.txt 2>/dev/null | sed 's/.*start-[0-9]*\.\([0-9]*\)\..*/\1/')
    echo "   page processes: $(echo $pids); waiting for the shader cache's lock: $(echo $stuck)"
    lsof -nP 2>/dev/null | grep -iE 'com\.apple\.metal|functions\.(data|list|maps)|libraries\.(data|list|maps)' | awk '{print "   " $1, $2, $4, $NF}' | sort | uniq -c | head -40
    for p in $stuck; do kill -9 "$p"; done
    sleep 4
    echo "   with those ended, these pages run: $(asked)"
  else
    again=$(grep -oE 'spike-again [a-z]+$' "$log" | cut -d' ' -f2 | paste -sd' ' -)
    echo "start $i: all four run after $((t * 250)) ms${again:+; asked for again: $again}"
    [ -n "$again" ] || rm -f "$log"
  fi
  pkill -x hurricane-party
  sleep 1.5
  rm -rf "$data"
done
echo "$short of $times starts were short of a page"
