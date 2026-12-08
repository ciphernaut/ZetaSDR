#!/bin/sh
# An example --ensure-cmd for one kind of model manager: one that loads a model when
# asked at <manager>/ensure/<id> and reports the loaded ids at <manager>/status.
# Change two things for yours: the LLM_MANAGER default (or set it in the environment),
# and the route shapes and the "healthy" test below.
#
# Use:  agent-check.py --ensure-cmd './scripts/agent-check/ensure-example.sh {model}'
set -eu

manager="${LLM_MANAGER:-http://llm-host:8080/manager}"
model="${1:?usage: ensure-example.sh MODEL_ID}"

curl -fsS -X POST "$manager/ensure/$model" >/dev/null

tries=0
while [ "$tries" -lt 120 ]; do
    if curl -fsS "$manager/status" | grep -q "\"$model\"[^}]*healthy"; then
        exit 0
    fi
    tries=$((tries + 1))
    sleep 5
done
echo "ensure-example: $model not healthy after 10 minutes" >&2
exit 1
