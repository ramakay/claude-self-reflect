#!/bin/sh
set -eu
# `agy login --status`: signed in.
[ "$1" != login ] || exit 0
echo start >> ../calls
printf '%s\n' "$@" > ../argv
printf '%s %s\n' "$CSR_NO_BRIDGE" "$CSR_NO_NEON" > ../child-env
cat > ../stdin
if [ -f ../truncate ]; then
    head -c 1024 ../stdin > ../received
fi
if [ -f ../tool-state ]; then
    printf '%s\n' '{"step_update":{"step_type":"tool","step_index":2,"state":"ACTIVE"}}'
    state=$(cat ../tool-state)
    printf '{"step_update":{"step_type":"tool","step_index":2,"state":"%s"}}\n' "$state"
    if [ "$state" = DONE ]; then exec sleep 30; fi
fi
cached=5
for arg do
    if [ "$arg" = --resume ]; then cached=25; fi
done
duration='"duration_seconds":2.75,'
if [ -f ../omit-duration ]; then duration=; fi
dream='dream: none'
if [ -f ../offer-dream ]; then
    dream='dream: What if the notes followed work on side branches?\nexplain:\n**Notes could follow side branches**\nTry the notes on the branch [session dc24d328].'
fi
printf '%s\n' '{"event":"result","result":{"status":"SUCCESS",'"$duration"'"conversation_id":"trial-thread","response":"'"$dream"'\nconfusing_claude: [{\"line\":\"A missed request\",\"evidence\":\"Turn 1: Initial request\"}]\nsame_page: {\"asks\":1,\"missed\":0,\"unclear\":0,\"line\":\"You asked for a test.\"}","usage":{"input_tokens":10,"cache_read_tokens":'"$cached"',"output_tokens":4}}}'
