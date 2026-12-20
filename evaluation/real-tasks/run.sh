#!/bin/bash
# usage: run.sh <fixture> <runname> <task...>
set -u
fx=$1; name=$2; shift 2
cd /opt/whimtest/runs && rm -rf "$name" && cp -r ../fixtures/$fx "$name" && cd "$name"
git init -q && git add -A && git -c user.email=t@t -c user.name=t commit -qm init
s=$(date +%s.%N)
/home/user/Whim/target/release/whim run --exec allow --json "$@" > ../$name.json 2> ../$name.err
echo "exit=$? secs=$(echo "$(date +%s.%N) - $s" | bc)"
