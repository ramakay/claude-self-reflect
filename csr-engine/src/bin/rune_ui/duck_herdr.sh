#!/bin/bash
# herdr for a test: one Claude window, idle and with an empty prompt; in focus while a file says so.
[ -e "@DIR@/focused" ] && focused=true || focused=false
status=idle; [ ! -e "@DIR@/busy" ] || status=working; [ ! -e "@DIR@/dialog" ] || status=blocked
sid=85ec442c-1afd-4f1b-a2ab-039d5c1552ad; [ ! -e "@DIR@/wrong" ] || sid=95ec442c-1afd-4f1b-a2ab-039d5c1552ad
agent='{"agent":"claude","agent_status":"'$status'","focused":'$focused',"pane_id":"w1:p1","terminal_id":"t1","agent_session":{"agent":"claude","source":"herdr:claude","kind":"id","value":"'$sid'"}}'
case "$1 $2" in
"agent list") echo "{\"result\":{\"agents\":[$agent]}}" ;;
"agent get") echo "{\"result\":{\"agent\":$agent}}" ;;
"pane get") echo "{\"result\":{\"pane\":$agent}}" ;;
"pane process-info") echo '{"result":{"process_info":{"foreground_process_group_id":42,"foreground_processes":[{"pid":42,"argv0":"claude","argv":["claude"]}]}}}' ;;
"pane send-text") echo "$4" >> "@DIR@/draft"; echo '{}' ;;
"agent focus") touch "@DIR@/focus"; echo '{}' ;;
"agent read") # A look stands here while a test holds it (herdr itself gets 0.8 s).
  [ -e "@DIR@/held" ] && { touch "@DIR@/asked"; while [ -e "@DIR@/held" ]; do sleep 0.02; done; }
  if [ -e "@DIR@/draft" ]; then printf '────────────────────\n❯ '; cat "@DIR@/draft"; printf '────────────────────\n';
  else printf '────────────────────\n❯\xc2\xa0\n────────────────────\n'; fi ;;
"agent prompt") echo "$4" >> "@DIR@/typed"
  echo "{\"result\":{\"agent\":$agent,\"type\":\"agent_prompted\"}}" ;;
*) exit 1 ;;
esac
