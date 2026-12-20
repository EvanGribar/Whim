#!/bin/bash
# usage: batch.sh <suffix> [extra whim flags via WHIM_* env]
sfx=$1
PA="The tests in tests/ are failing (run them with: python3 -m pytest -q). Find the bug, fix it in the source code (not the tests), and confirm the tests pass."
PB="Add a --top N option to the textstats CLI. Implement top_words(text, n) in textstats/stats.py: it returns a list of (word, count) tuples for the n most common words, compared case-insensitively (words lowercased), sorted by count descending with ties broken alphabetically. In textstats/cli.py, when --top N is given, print one line per word as 'word: count' after the 'words:' line (and after 'lines:' if --lines is also given). Add tests to tests/test_stats.py, and run python3 -m pytest -q to confirm everything passes."
PC="cargo test fails in this Rust crate. Find and fix the bug in src/lib.rs, then run cargo test to confirm the tests pass."
for t in a b c; do
  case $t in a) fx=a_pricing; p=$PA;; b) fx=b_textstats; p=$PB;; c) fx=c_duration; p=$PC;; esac
  echo "== $t$sfx $(/opt/whimtest/run.sh $fx $t$sfx "$p")"
done
