#!/bin/sh
set -eu
echo start >> ../calls
printf '%s\n' "$@" > ../argv
printf '%s %s\n' "$CSR_NO_BRIDGE" "$CSR_NO_NEON" > ../child-env
cat > ../stdin
cached=5
for arg do
    if [ "$arg" = --resume ]; then cached=25; fi
done
printf '%s\n' '{"event":"result","result":{"status":"SUCCESS","conversation_id":"trial-thread","response":"dream: none\nconfusing_claude: [{\"line\":\"A missed request\",\"evidence\":\"Turn 1: Initial request\"}]\nsame_page: {\"asks\":1,\"missed\":0,\"unclear\":0,\"line\":\"You asked for a test.\"}","usage":{"input_tokens":10,"cache_read_tokens":'"$cached"',"output_tokens":4}}}'
