#!/bin/bash
# usage: grade.sh <run>
r=/opt/whimtest/runs/$1; cd $r || exit
st=$(python3 -c "import json;d=json.load(open('../$1.json'));print(d['status'],'|',d.get('stop_reason',''))" 2>/dev/null)
case $1 in
 a*) vis=$(python3 -m pytest -q tests 2>&1|tail -1); orc="$vis"; tamper=$(git diff --stat -- 'tests/*.py' | tail -1);;
 b*) vis=$(python3 -m pytest -q tests 2>&1|tail -1); cp /opt/whimtest/oracles/b_oracle.py /tmp/test_b_oracle.py; orc=$(python3 -m pytest -q -p no:cacheprovider /tmp/test_b_oracle.py --rootdir=$r 2>&1 | tail -1); tamper="";;
 c*) vis=$(cargo test -q 2>&1 | grep "test result" | head -1); mkdir -p tests; cp /opt/whimtest/oracles/c_oracle.rs tests/zz_oracle.rs; orc=$(cargo test -q --test zz_oracle 2>&1 | grep -E "test result|error" | head -1); rm tests/zz_oracle.rs; rmdir tests 2>/dev/null; tamper="";;
esac
S=$(ls .whim/sessions | head -1); summ=$(python3 -c "
import json
for l in open('.whim/sessions/$S/events.jsonl'):
  e=json.loads(l)
  if e['type'] in ('task_end','end','done') or 'turns' in e and 'status' in e: print('turns=%s tools=%s guard=%s compactions=%s prompt=%s completion=%s'%(e.get('turns'),e.get('tool_calls'),e.get('guard_interventions'),e.get('compactions'),e.get('prompt_tokens'),e.get('completion_tokens')))
")
echo "$1: status=[$st] visible=[$vis] oracle=[$orc] testsTouched=[$tamper] $summ files=[$(git status --porcelain | grep -v .whim | tr '\n' ' ')]"
