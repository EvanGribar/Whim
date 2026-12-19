"""End-to-end deterministic integration tests for the Whim agent vertical slice."""

from __future__ import annotations

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from whim.agent import Agent, AgentConfig
from whim.provider import ModelResponse, ScriptedProvider, ToolCall, Usage


class TestAgentIntegration(unittest.TestCase):
    def test_full_vertical_slice_bugfix_with_edit_recovery(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            ws = Path(tmp)
            (ws / "mathlib.py").write_text(
                "def multiply(a, b):\n    return a + b\n", encoding="utf-8"
            )
            (ws / "test_mathlib.py").write_text(
                "from mathlib import multiply\nassert multiply(3, 4) == 12\nprint('OK')\n",
                encoding="utf-8",
            )

            provider = ScriptedProvider(
                [
                    # 1. Inspect workspace via find
                    ModelResponse(
                        content="",
                        tool_calls=[ToolCall("c1", "find", {"glob": "*.py"})],
                        usage=Usage(120, 12, 0, 120),
                    ),
                    # 2. Try an imperfect edit (wrong whitespace/text) -> gets closest-region hint
                    ModelResponse(
                        content="",
                        tool_calls=[ToolCall("c2", "edit", {"path": "mathlib.py", "old": "return a - b", "new": "return a * b"})],
                        usage=Usage(160, 20, 100, 60),
                    ),
                    # 3. Retry exact same failing edit -> blocked deterministically by LoopGuard
                    ModelResponse(
                        content="",
                        tool_calls=[ToolCall("c3", "edit", {"path": "mathlib.py", "old": "return a - b", "new": "return a * b"})],
                        usage=Usage(220, 20, 150, 70),
                    ),
                    # 4. Adapt using the hint and apply the exact edit
                    ModelResponse(
                        content="",
                        tool_calls=[ToolCall("c4", "edit", {"path": "mathlib.py", "old": "return a + b", "new": "return a * b"})],
                        usage=Usage(260, 20, 210, 50),
                    ),
                    # 5. Verify via exec
                    ModelResponse(
                        content="",
                        tool_calls=[ToolCall("c5", "exec", {"cmd": f'"{sys.executable}" test_mathlib.py'})],
                        usage=Usage(300, 15, 250, 50),
                    ),
                    # 6. Finish
                    ModelResponse(
                        content="Fixed multiply() to use `*` and verified test_mathlib.py prints OK.",
                        usage=Usage(320, 18, 290, 30),
                    ),
                ]
            )

            agent = Agent(ws, provider, config=AgentConfig(max_turns=10))
            result = agent.run("Fix multiply in mathlib.py and verify it passes.")

            self.assertEqual(result.status, "completed")
            self.assertEqual(result.turns, 6)
            self.assertEqual(result.tool_calls, 5)
            self.assertEqual(result.guard_interventions, 1)
            self.assertEqual(result.cache_n, 1000)
            self.assertIn("return a * b", (ws / "mathlib.py").read_text(encoding="utf-8"))
            self.assertIsNotNone(result.events_path)
            assert result.events_path is not None
            self.assertTrue(result.events_path.exists())

            # Verify CLI inspect reads the recorded session cleanly.
            insp = subprocess.run(
                [sys.executable, "-B", "-m", "whim", "inspect", result.session_id, "-w", str(ws), "--json"],
                capture_output=True,
                text=True,
                check=True,
            )
            summary = json.loads(insp.stdout)
            self.assertEqual(summary["final_status"], "completed")
            self.assertEqual(summary["guard_interventions"], 1)

    def test_loop_guard_stops_repeated_search_streak(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            ws = Path(tmp)
            (ws / "readme.txt").write_text("hello world\n", encoding="utf-8")
            provider = ScriptedProvider(
                [
                    ModelResponse("", [ToolCall(f"s{i}", "find", {"pattern": f"missing_{i}"})])
                    for i in range(8)
                ]
            )
            agent = Agent(ws, provider, config=AgentConfig(max_turns=10, persist_session=False))
            result = agent.run("Find nonexistent token.")
            self.assertEqual(result.status, "loop_detected")
            self.assertIn("search_streak", result.stop_reason)
            self.assertLessEqual(result.tool_calls, 5)


if __name__ == "__main__":
    unittest.main()
