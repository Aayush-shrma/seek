#!/bin/bash
# Every state of the bar in one picture, with made-up data, in Edge (Windows, Git Bash).
#   bash shot.sh <name> <case>...     → prints the picture's path. Cases are in mock.js.
#   ES=1 in Spanish, LIGHT=1 light, W/T size of one, K columns
#   bash shot.sh keys                 → runs drive.js: the keyboard, prints ok/FAIL
set -e
B="$(cd "$(dirname "$0")"; pwd)"; ROOT="$(cd "$B/../../../.."; pwd)"; H="${TEMP:-/tmp}/seek-bench"; H="$(cygpath -u "$H")"
N=$1; shift || true; U="$H/$N"; rm -rf "$U"; mkdir -p "$H"; cp -r "$ROOT/ui" "$U"; cp "$B/mock.js" "$B/drive.js" "$U/"
if [ -n "$ES" ]; then printf 'window.LANG_DICT=' > "$U/dict.js"; cat "$U/lang/es.json" >> "$U/dict.js"; else echo > "$U/dict.js"; fi
sed -i 's#<script src="lang.js">#<script src="dict.js"></script><script src="mock.js"></script>&#' "$U/index.html"
[ -n "$LIGHT" ] && sed -i 's/prefers-color-scheme: light/min-width: 1px/' "$U/style.css"
edge() { timeout 50 "/c/Program Files (x86)/Microsoft/Edge/Application/msedge.exe" --headless=new --disable-gpu --no-first-run --allow-file-access-from-files --user-data-dir="$(cygpath -w "$H/profile-$N")" "$@" 2>/dev/null; }
if [ "$N" = keys ]; then
  sed -i 's#<script src="app.js"></script>#&<script src="drive.js"></script>#' "$U/index.html"
  R="$(edge --virtual-time-budget=40000 --dump-dom "file:///$(cygpath -m "$U/index.html")?c=keys" | sed -n '/id="R"/,/<\/pre>/p' | sed 's/<[^>]*>//g')"
  echo "$R"; grep -q '^BAD 0$' <<< "$R"; exit
fi
W=${W:-700}; T=${T:-470}; K=${K:-3}; n=$#
{ echo "<body style='margin:0;background:#3a3f4a;display:grid;grid-template-columns:repeat($K,${W}px);font:12px sans-serif;color:#fff'>"; for c in "$@"; do echo "<div style='padding:4px'>$c<iframe src='index.html?c=$c' style='border:0;width:$((W-10))px;height:${T}px;display:block'></iframe></div>"; done; } > "$U/grid.html"
edge --force-prefers-reduced-motion --window-size=$((W*K)),$(( (T+24)*((n+K-1)/K) )) --virtual-time-budget=6000 --screenshot="$(cygpath -w "$H/$N.png")" "file:///$(cygpath -m "$U/grid.html")" >/dev/null
cygpath -m "$H/$N.png"
