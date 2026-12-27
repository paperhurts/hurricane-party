#!/bin/sh
# starts.sh APP [times]: docs/spike-macos.md. Does every page of the player
# run, every time it is started? Once in run 8, on macOS 15, Main's never did.
# A page that ran has asked the engine where it is (spike-hello).
app=$1
times=${2:-20}
data="$HOME/Library/Application Support/dev.paperhurts.hurricane-party"
short=0
i=0
while [ $i -lt "$times" ]; do
  i=$((i + 1))
  log="$PWD/shots/start-$i.log"
  : > "$log"
  open -n --stdout "$log" --stderr "$log" "$app"
  t=0
  while [ $t -lt 60 ]; do
    [ "$(grep -o 'spike-hello [a-z]*' "$log" | sort -u | grep -c .)" -ge 3 ] && break
    t=$((t + 1)); sleep 0.5
  done
  said=$(grep -o 'spike-hello [a-z]*' "$log" | sort -u | cut -d' ' -f2 | paste -sd' ' -)
  pages=$(grep -o 'spike-page [a-z]* Finished' "$log" | sort -u | cut -d' ' -f2 | paste -sd' ' -)
  echo "start $i: after $((t / 2)) s these pages had asked: $said; these had loaded: $pages"
  if [ $t -ge 60 ]; then
    short=$((short + 1))
    screencapture -x "shots/start-$i.png"
    grep spike-page "$log"
    ps -axo pid,etime,time,rss,state,command | grep '[c]om.apple.WebKit' | cut -c1-140
    log show --last 45s --style compact --predicate 'process CONTAINS "WebKit" OR process == "hurricane-party"' > "shots/start-$i.system.txt" 2>/dev/null
    grep -iE 'WebContent|WebPageProxy' "shots/start-$i.system.txt" | grep -iE 'crash|terminat|unresponsive|fail|error' | cut -c1-240 | head -30
    for p in $(pgrep -f com.apple.WebKit.WebContent); do sample "$p" 1 -file "shots/start-$i.$p.sample.txt" > /dev/null 2>&1; done
  else
    rm -f "$log"
  fi
  pkill -x hurricane-party
  sleep 2
  rm -rf "$data"
done
echo "$short of $times starts were short of a page"
