// Made-up data for previewing the screens in a browser. Nothing here runs a model.
import type { Backend, Event, FileDiff, Line } from "./api";

let emit: (event: Event) => void = () => {};

const lines = (rows: [Line["kind"], number, string][]): Line[] => rows.map(([kind, number, text]) => ({ kind, number, text }));

const fix: FileDiff = {
  added: 6,
  removed: 4,
  lines: lines([
    [" ", 39, "    /// The amount due, in cents."],
    [" ", 40, "    pub fn total(&self) -> u64 {"],
    ["-", 41, "        self.lines"],
    ["-", 42, "            .iter()"],
    ["-", 43, "            .map(|line| round_cents(line.amount() * self.rate()))"],
    ["-", 44, "            .sum()"],
    ["+", 41, "        let exact: Decimal = self"],
    ["+", 42, "            .lines"],
    ["+", 43, "            .iter()"],
    ["+", 44, "            .map(|line| line.amount() * self.rate())"],
    ["+", 45, "            .sum();"],
    ["+", 46, "        round_cents(exact)"],
    [" ", 47, "    }"],
  ]),
};

const test: FileDiff = {
  added: 7,
  removed: 0,
  lines: lines([
    [" ", 24, "}"],
    ["+", 26, "#[test]"],
    ["+", 27, "fn discount_rounds_once_across_three_lines() {"],
    ["+", 28, "    let invoice = Invoice::new(dec!(0.15))"],
    ["+", 29, '        .line("Design review", dec!(0.10))'],
    ["+", 30, '        .line("Hosting", dec!(0.10));'],
    ["+", 33, "    // Rounded once, not per line."],
    ["+", 34, "    assert_eq!(invoice.total(), 17);"],
  ]),
};

const script: Event[] = [
  { type: "started", task: "Invoice totals are a cent off when a discount applies. Find out why and fix it.", images: [] },
  { type: "tool_start", name: "read", summary: "read src/invoice.rs" },
  { type: "tool_end", name: "read", ok: true, summary: "ok · 51 line(s)" },
  { type: "text", delta: "Each line was rounded after the discount, so the rounding error added up. `total()` now adds exact amounts and rounds once." },
  { type: "tool_start", name: "edit", summary: "edit src/invoice.rs" },
  { type: "file_changed", path: "src/invoice.rs", created: false, diff: fix },
  { type: "tool_end", name: "edit", ok: true, summary: "ok" },
  { type: "tool_start", name: "exec", summary: "$ cargo test" },
  { type: "tool_end", name: "exec", ok: true, summary: "ok · 14 passed" },
  {
    type: "done",
    status: "completed",
    stop_reason: "final_answer",
    final_answer: "",
    context_percent: 34,
    verification: { status: "verified", reason: "cargo test passed after the last edit", test_command: "cargo test" },
  },
  { type: "started", task: "Add a regression test for the three-line case.", images: [] },
  { type: "tool_start", name: "edit", summary: "edit tests/invoice.rs" },
  { type: "file_changed", path: "tests/invoice.rs", created: false, diff: test },
  { type: "tool_end", name: "edit", ok: true, summary: "ok" },
  { type: "approval", id: 1, capability: "exec", tool: "exec", detail: "cargo test --test invoice", diff: null, prefixes: ["cargo test"] },
];

const folder = "C:\\Users\\Maya\\code\\tally";
const setup = { provider: "openrouter", base_url: null, model: "qwen/qwen3-coder", folder };

export const demo: Backend = {
  getSetup: async () => (new URLSearchParams(location.search).get("screen") === "setup" ? null : setup),
  connect: async () => ({ session_id: "demo", events: null, history: [] }),
  openSession: async (_mode, id) => {
    if (id === null) setTimeout(() => script.forEach(emit));
    return { session_id: "demo", events: null, history: [] };
  },
  listSessions: async () => {
    const now = Date.now() / 1000;
    return [
      { id: "demo", title: "Fix invoice rounding", modified: now },
      { id: "b", title: "Add CSV export", modified: now - 7200 },
      { id: "c", title: "Explain the sync retry logic", modified: now - 90000 },
    ];
  },
  send: async (task, { images }) => emit({ type: "started", task, images: images.map((i) => i.name) }),
  compact: async () => {
    emit({ type: "compacting" });
    setTimeout(() => emit({ type: "compacted", tokens_before: 4200, tokens_after: 900, context_percent: 8, note: null }), 600);
  },
  chatgptAccount: async () => null,
  chatgptLogin: async (onLink) => {
    onLink("https://auth.openai.com/authorize?demo");
    await new Promise((r) => setTimeout(r, 1500));
    return "maya@example.com";
  },
  chatgptLogout: async () => {},
  answer: async (_id, choice) => {
    emit({ type: "tool_start", name: "exec", summary: "$ cargo test --test invoice" });
    emit({ type: "tool_end", name: "exec", ok: choice !== "deny", summary: choice === "deny" ? "denied" : "ok" });
    emit({
      type: "done",
      status: "completed",
      stop_reason: "final_answer",
      final_answer: "",
      context_percent: 41,
      verification: { status: choice === "deny" ? "unverified" : "verified", reason: choice === "deny" ? "files changed after the last test run" : "cargo test passed after the last edit", test_command: null },
    });
  },
  cancel: async () => {},
  undo: async () => emit({ type: "undone", restored: ["src/invoice.rs", "tests/invoice.rs"], removed: [], commands: 1, warnings: [] }),
  pickFolder: async () => folder,
  listModels: async () => ["qwen/qwen3-coder", "openai/gpt-oss-120b"],
  detectLocal: async () => [{ provider: "ollama", models: ["qwen3:14b", "qwen3:4b"] }],
  subscribe: async (handler) => {
    emit = handler;
    return () => {};
  },
};
