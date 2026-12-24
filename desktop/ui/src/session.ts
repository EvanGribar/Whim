// What the task screen shows, built from the runtime's events.
import type { Event, FileDiff, Past, Verification } from "./api";

export type Item =
  | { kind: "said"; text: string; images: string[] }
  | { kind: "text"; text: string }
  | { kind: "tool"; summary: string; ok?: boolean; result?: string }
  | { kind: "check"; verification: Verification }
  | { kind: "notice"; text: string };

export type Approval = Extract<Event, { type: "approval" }>;

export type Session = {
  items: Item[];
  changes: Record<string, FileDiff>;
  approval: Approval | null;
  busy: boolean;
  context: number;
};

export const empty: Session = { items: [], changes: {}, approval: null, busy: false, context: 0 };

export type Action = Event | { type: "opened"; events: Event[] | null; history: Past[] } | { type: "answered" };

const add = (s: Session, item: Item): Session => ({ ...s, items: [...s.items, item] });

export function reduce(s: Session, a: Action): Session {
  switch (a.type) {
    case "opened":
      // A recorded session is played back as it happened, diffs and checks included.
      if (a.events) return { ...a.events.reduce(reduce, empty), busy: false, approval: null };
      return {
        ...empty,
        items: a.history.map((p): Item =>
          p.type === "tool"
            ? { kind: "tool", summary: p.summary }
            : p.type === "said"
              ? { kind: "said", text: p.text, images: p.images }
              : { kind: "text", text: p.text },
        ),
      };
    case "started":
      return add({ ...s, busy: true }, { kind: "said", text: a.task, images: a.images ?? [] });
    case "compacting":
      return { ...s, busy: true };
    case "compacted": {
      const what = a.note ? `Shortened old steps (${a.note})` : "Summarized the conversation";
      const text = `${what}: about ${a.tokens_before.toLocaleString()} to ${a.tokens_after.toLocaleString()} tokens.`;
      return add({ ...s, busy: false, context: a.context_percent }, { kind: "notice", text });
    }
    case "text": {
      const last = s.items.at(-1);
      return last?.kind === "text"
        ? { ...s, items: [...s.items.slice(0, -1), { kind: "text", text: last.text + a.delta }] }
        : add(s, { kind: "text", text: a.delta });
    }
    case "tool_start":
      return add(s, { kind: "tool", summary: a.summary });
    case "tool_end": {
      // Read-only calls can run side by side; results arrive in call order.
      const i = s.items.findIndex((item) => item.kind === "tool" && item.ok === undefined && s.busy);
      if (i < 0) return s;
      const items = [...s.items];
      items[i] = { ...(items[i] as Extract<Item, { kind: "tool" }>), ok: a.ok, result: a.summary };
      return { ...s, items };
    }
    case "file_changed": {
      if (!a.diff) return s;
      const old = s.changes[a.path];
      const merged = old
        ? {
            added: old.added + a.diff.added,
            removed: old.removed + a.diff.removed,
            lines: [...old.lines, { kind: "@" as const, number: 0, text: "" }, ...a.diff.lines],
          }
        : a.diff;
      return { ...s, changes: { ...s.changes, [a.path]: merged } };
    }
    case "approval":
      return { ...s, approval: a };
    case "answered":
      return { ...s, approval: null };
    case "notice":
      return add(s, { kind: "notice", text: a.text });
    case "done": {
      let next: Session = { ...s, busy: false, approval: null, context: a.context_percent };
      // A provider error or a reply that was not streamed is only in the result.
      if (a.final_answer && !s.items.some((i) => i.kind === "text" && i.text.includes(a.final_answer)))
        next = add(next, { kind: a.status === "completed" ? "text" : "notice", text: a.final_answer });
      if (a.status !== "completed") next = add(next, { kind: "notice", text: `Stopped: ${a.stop_reason.replaceAll("_", " ")}` });
      return a.verification.status === "no_changes" ? next : add(next, { kind: "check", verification: a.verification });
    }
    case "undone": {
      const files = [...a.restored, ...a.removed];
      const note = a.commands > 0 ? " Changes made by commands stay." : "";
      const text = `Undid ${files.join(", ")}.${note}${a.warnings.map((w) => ` ${w}`).join("")}`;
      const changes = Object.fromEntries(Object.entries(s.changes).filter(([path]) => !files.includes(path)));
      return add({ ...s, busy: false, changes }, { kind: "notice", text });
    }
    case "error":
      return add({ ...s, busy: false }, { kind: "notice", text: a.message });
    case "generating":
      return s;
  }
}
