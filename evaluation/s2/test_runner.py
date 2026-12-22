"""Unit tests for Stage 2 runner reproducibility: portable paths, SHA-256 checks, deterministic shuffle."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

try:
    from . import runner
except ImportError:
    import runner


class Stage2RunnerTests(unittest.TestCase):
    def test_resolve_model_path_precedence_and_fallbacks(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            cli_dir = root / "cli_models"
            env_dir = root / "env_models"
            cache_dir = root / "cache"
            pilot_dir = root / "pilot"
            for d in (cli_dir, env_dir, cache_dir / "models", pilot_dir):
                d.mkdir(parents=True, exist_ok=True)

            # 1. Explicit --models-dir wins over WHIM_MODELS_DIR and defaults
            with (
                patch.dict(os.environ, {"WHIM_MODELS_DIR": str(env_dir)}, clear=False),
                patch.object(runner, "CACHE", cache_dir),
                patch.object(runner, "PILOT_DIR", pilot_dir),
            ):
                self.assertEqual(
                    runner.resolve_model_path("1.7b", models_dir=cli_dir),
                    cli_dir / "1.7.gguf",
                )

            # 2. WHIM_MODELS_DIR wins over CACHE/models and .pilot/
            with (
                patch.dict(os.environ, {"WHIM_MODELS_DIR": str(env_dir)}, clear=False),
                patch.object(runner, "CACHE", cache_dir),
                patch.object(runner, "PILOT_DIR", pilot_dir),
            ):
                self.assertEqual(
                    runner.resolve_model_path("4b"),
                    env_dir / "qwen3-4b-instruct-2507.gguf",
                )

            # 3. Repo-relative .pilot/ fallback when CACHE/models does not have the file
            pilot_model = pilot_dir / "1.7.gguf"
            pilot_model.write_bytes(b"pilot-weights")
            env_clean = {k: v for k, v in os.environ.items() if k != "WHIM_MODELS_DIR"}
            with (
                patch.dict(os.environ, env_clean, clear=True),
                patch.object(runner, "CACHE", cache_dir),
                patch.object(runner, "PILOT_DIR", pilot_dir),
            ):
                self.assertEqual(runner.resolve_model_path("1.7b"), pilot_model)

                # 4. CACHE/models takes precedence over .pilot/ when present
                cache_model = cache_dir / "models" / "1.7.gguf"
                cache_model.write_bytes(b"cache-weights")
                self.assertEqual(runner.resolve_model_path("1.7b"), cache_model)

                # 5. Missing everywhere returns primary CACHE/models target path
                self.assertEqual(
                    runner.resolve_model_path("0.6b"),
                    cache_dir / "models" / "0.6.gguf",
                )

    def test_verify_model_file_pass_missing_and_mismatch(self) -> None:
        payload = b"synthetic-gguf-payload"
        expected_sha = hashlib.sha256(payload).hexdigest()
        fake_models = {
            "test-model": {
                "id": "Test-Model",
                "filename": "test.gguf",
                "sha256": expected_sha,
            }
        }
        with tempfile.TemporaryDirectory() as td:
            mdir = Path(td)
            model_file = mdir / "test.gguf"
            with patch.object(runner, "MODELS", fake_models):
                # Missing file -> FileNotFoundError
                with self.assertRaises(FileNotFoundError):
                    runner.verify_model_file("test-model", models_dir=mdir)

                # Matching digest -> succeeds and returns resolved path
                model_file.write_bytes(payload)
                self.assertEqual(
                    runner.verify_model_file("test-model", models_dir=mdir),
                    model_file,
                )

                # Corrupted/mismatched digest -> ValueError
                model_file.write_bytes(b"corrupted-gguf-payload")
                with self.assertRaises(ValueError):
                    runner.verify_model_file("test-model", models_dir=mdir)

    def test_run_benchmark_fails_fast_before_spawning_server_or_proxy(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            mdir = root / "models"
            mdir.mkdir()
            out_path = root / "trace.jsonl"
            args = argparse.Namespace(
                models="1.7b",
                harnesses="minimal",
                tasks="explore-01",
                repeats=1,
                max_turns=2,
                max_tokens=64,
                timeout=30,
                models_dir=mdir,
                output=str(out_path),
                cache_prompt=False,
                resume=False,
            )
            with (
                patch.object(runner.subprocess, "Popen") as mock_popen,
                patch.object(runner, "RecordingProxy") as mock_proxy,
            ):
                # Missing file fails before Popen or RecordingProxy
                with self.assertRaises(FileNotFoundError):
                    runner.run_benchmark(args)
                mock_popen.assert_not_called()
                mock_proxy.assert_not_called()
                self.assertFalse(out_path.exists())

                # Mismatched file fails before Popen or RecordingProxy
                (mdir / "1.7.gguf").write_bytes(b"wrong-bytes")
                with self.assertRaises(ValueError):
                    runner.run_benchmark(args)
                mock_popen.assert_not_called()
                mock_proxy.assert_not_called()
                self.assertFalse(out_path.exists())

    def test_shuffle_order_is_deterministic_across_pythonhashseed(self) -> None:
        s2_dir = Path(__file__).resolve().parent
        code = (
            "import json, runner; "
            "tasks = ['explore-01', 'bugfix-01', 'feature-01', 'tool-01', 'retrieve-01', 'recover-01']; "
            "harnesses = ['minimal', 'pi', 'opencode', 'loop']; "
            "out = {f'{mk}:{rep}': runner.shuffle_pairs(tasks, harnesses, rep, mk) "
            "for mk in ('0.6b', '1.7b', '4b') for rep in (0, 1, 2)}; "
            "print(json.dumps(out))"
        )
        results = []
        for hash_seed in ("1", "42", "999999"):
            env = os.environ.copy()
            env["PYTHONHASHSEED"] = hash_seed
            proc = subprocess.run(
                [sys.executable, "-B", "-c", code],
                cwd=s2_dir,
                env=env,
                capture_output=True,
                text=True,
                check=True,
            )
            results.append(json.loads(proc.stdout))
        self.assertEqual(results[0], results[1])
        self.assertEqual(results[1], results[2])


if __name__ == "__main__":
    unittest.main()
