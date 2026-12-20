#!/bin/bash
cd /opt/whimtest/runs/$1 && python3 -c "
import json,glob
for l in open(glob.glob('.whim/sessions/*/events.jsonl')[0]):
  e=json.loads(l)
  t=e['type']
  if t=='llm_response': print('LLM', e.get('finish_reason'), e.get('completion_tokens'), 'p=%s c=%s'%(e.get('prompt_n'),e.get('cache_n')), repr(e.get('content_preview',''))[:200])
  elif t=='tool_start': print('  CALL', e['tool'], json.dumps(e['args'])[:220])
  elif t=='tool_result': print('  ->', 'ok' if e['ok'] else 'ERR', e.get('error_class'), e.get('exit_code'))
  elif t not in ('turn_start','task'): print(' ', t, json.dumps(e)[:250])
"
