"""Command-line interface for the Whim local-first coding agent runtime."""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

from . import __version__
from .agent import SYSTEM_PROMPT, Agent, AgentConfig
from .context import ContextBudget, estimate_schemas_tokens, estimate_tokens
from .events import load_events, summarize_events
from .provider import OpenAICompatProvider
from .tools import create_default_registry


def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="whim",
        description="Whim: compact, local-first coding agent runtime.",
    )
    parser.add_argument("--version", action="version", version=f"whim {__version__}")
    sub = parser.add_subparsers(dest="command")

    run_p = sub.add_parser("run", help="Run a single task in a workspace.")
    run_p.add_argument("task", help="Task prompt for the agent.")
    run_p.add_argument("--workspace", "-w", default=".", help="Workspace directory (default: .)")
    run_p.add_argument(
        "--base-url",
        default="http://127.0.0.1:8080/v1",
        help="OpenAI-compatible API base URL (default: http://127.0.0.1:8080/v1).",
    )
    run_p.add_argument("--model", "-m", default="local", help="Model name (default: local).")
    run_p.add_argument("--api-key", default=None, help="Optional API key (defaults to OPENAI_API_KEY).")
    run_p.add_argument("--max-turns", type=int, default=16, help="Maximum agent turns (default: 16).")
    run_p.add_argument("--max-tokens", type=int, default=1024, help="Max completion tokens per turn.")
    run_p.add_argument("--context-budget", type=int, default=12288, help="Prompt token compaction budget.")
    run_p.add_argument("--temperature", type=float, default=0.0, help="Sampling temperature (default: 0.0).")
    run_p.add_argument("--seed", type=int, default=0, help="Sampling seed (default: 0).")
    run_p.add_argument("--no-cache", action="store_true", help="Disable llama.cpp cache_prompt flag.")
    run_p.add_argument("--no-persist", action="store_true", help="Do not write session files to .whim/.")
    run_p.add_argument("--json", action="store_true", help="Emit JSON result to stdout.")

    tools_p = sub.add_parser("tools", help="Show active/optional tool schemas and prompt footprint.")
    tools_p.add_argument("--json", action="store_true", help="Emit schemas as JSON.")

    insp_p = sub.add_parser("inspect", help="Inspect a recorded session event log.")
    insp_p.add_argument("session", help="Session ID under .whim/sessions/ or direct path to events.jsonl.")
    insp_p.add_argument("--workspace", "-w", default=".", help="Workspace directory (default: .)")
    insp_p.add_argument("--json", action="store_true", help="Emit summary as JSON.")

    return parser


def _cmd_tools(args: argparse.Namespace) -> int:
    reg = create_default_registry()
    schemas = reg.active_schemas()
    schema_json = json.dumps(schemas, separators=(",", ":"))
    sys_chars = len(SYSTEM_PROMPT)
    schema_chars = len(schema_json)
    total_chars = sys_chars + schema_chars

    if args.json:
        print(
            json.dumps(
                {
                    "system_prompt_chars": sys_chars,
                    "system_prompt_est_tokens": estimate_tokens(SYSTEM_PROMPT),
                    "core_schema_chars": schema_chars,
                    "core_schema_est_tokens": estimate_schemas_tokens(schemas),
                    "total_static_chars": total_chars,
                    "total_static_est_tokens": estimate_tokens(SYSTEM_PROMPT) + estimate_schemas_tokens(schemas),
                    "active_tools": [s.name for s in reg.active_specs()],
                    "optional_tools": [s.name for s in reg.inactive_specs()],
                    "schemas": schemas,
                },
                indent=2,
            )
        )
        return 0

    print(f"Whim {__version__} static prompt footprint")
    print(f"  system prompt : {sys_chars:5d} chars (~{estimate_tokens(SYSTEM_PROMPT)} tok)")
    print(f"  core schemas  : {schema_chars:5d} chars (~{estimate_schemas_tokens(schemas)} tok)")
    print(f"  total 1st turn: {total_chars:5d} chars (~{estimate_tokens(SYSTEM_PROMPT) + estimate_schemas_tokens(schemas)} tok)")
    print(f"  active tools  : {', '.join(s.name for s in reg.active_specs())}")
    print(f"  optional tools: {', '.join(s.name for s in reg.inactive_specs())}")
    return 0


def _cmd_inspect(args: argparse.Namespace) -> int:
    target = Path(args.session)
    if not target.exists():
        candidate = Path(args.workspace).resolve() / ".whim" / "sessions" / args.session / "events.jsonl"
        target = candidate
    if not target.exists():
        print(f"error: session log not found: {args.session}", file=sys.stderr)
        return 1

    events = load_events(target)
    summary = summarize_events(events)
    if args.json:
        print(json.dumps(summary.__dict__, indent=2))
        return 0

    print(f"Session: {summary.session_id} ({summary.final_status})")
    print(f"  events              : {summary.event_count}")
    print(f"  turns / tool calls  : {summary.turns} / {summary.tool_calls}")
    print(f"  prompt / completion : {summary.prompt_tokens} / {summary.completion_tokens} tok")
    print(f"  cache_n / prompt_n  : {summary.cache_n} / {summary.prompt_n}")
    print(f"  guard interventions : {summary.guard_interventions}")
    print(f"  compactions         : {summary.compactions}")
    if summary.in_flight_tools:
        print(f"  UNKNOWN in-flight   : {', '.join(summary.in_flight_tools)}")
    return 0


def _cmd_run(args: argparse.Namespace) -> int:
    workspace = Path(args.workspace).resolve()
    provider = OpenAICompatProvider(
        base_url=args.base_url,
        model=args.model,
        api_key=args.api_key,
        temperature=args.temperature,
        max_tokens=args.max_tokens,
        seed=args.seed,
        cache_prompt=not args.no_cache,
    )
    config = AgentConfig(
        max_turns=args.max_turns,
        context_budget=ContextBudget(max_tokens=args.context_budget),
        persist_session=not args.no_persist,
    )
    agent = Agent(workspace, provider, config=config)
    result = agent.run(args.task)

    if args.json:
        payload = {
            "status": result.status,
            "stop_reason": result.stop_reason,
            "final_answer": result.final_answer,
            "turns": result.turns,
            "tool_calls": result.tool_calls,
            "prompt_tokens": result.prompt_tokens,
            "completion_tokens": result.completion_tokens,
            "cache_n": result.cache_n,
            "prompt_n": result.prompt_n,
            "guard_interventions": result.guard_interventions,
            "compactions": result.compactions,
            "wall_ms": result.wall_ms,
            "session_id": result.session_id,
            "events_path": str(result.events_path) if result.events_path else None,
        }
        print(json.dumps(payload, indent=2))
    else:
        print(result.final_answer)
        meta = (
            f"[{result.status} | {result.turns}t | {result.tool_calls} tools | "
            f"{result.prompt_tokens}+{result.completion_tokens} tok | "
            f"cache_n={result.cache_n} | guard={result.guard_interventions} | "
            f"{result.wall_ms}ms | session={result.session_id}]"
        )
        print(meta, file=sys.stderr)

    return 0 if result.status == "completed" else 2


def main(argv: list[str] | None = None) -> int:
    parser = _build_parser()
    args = parser.parse_args(argv)
    if args.command == "tools":
        return _cmd_tools(args)
    if args.command == "inspect":
        return _cmd_inspect(args)
    if args.command == "run":
        return _cmd_run(args)
    parser.print_help()
    return 0
