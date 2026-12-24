// How the screens reach the runtime. In the app these are Tauri commands; in a
// plain browser a scripted demo stands in, so the design can still be previewed.
import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { demo } from "./demo";

export type Line = { kind: "+" | "-" | " " | "@"; number: number; text: string };
export type FileDiff = { added: number; removed: number; lines: Line[] };
export type Verification = { status: "verified" | "unverified" | "failed" | "no_changes"; reason: string; test_command: string | null };

export type Event =
  | { type: "started"; task: string }
  | { type: "text"; delta: string }
  | { type: "generating" }
  | { type: "tool_start"; name: string; summary: string }
  | { type: "tool_end"; name: string; ok: boolean; summary: string }
  | { type: "file_changed"; path: string; created: boolean; diff: FileDiff | null }
  | { type: "approval"; id: number; capability: string; tool: string; detail: string; diff: FileDiff | null; prefixes: string[] }
  | { type: "notice"; text: string }
  | { type: "done"; status: string; stop_reason: string; final_answer: string; verification: Verification; context_percent: number }
  | { type: "undone"; restored: string[]; removed: string[]; commands: number; warnings: string[] }
  | { type: "error"; message: string };

export type Setup = { provider: string; base_url: string | null; model: string; folder: string };
export type Past = { type: "said"; text: string } | { type: "text"; text: string } | { type: "tool"; summary: string };
export type Opened = { session_id: string; history: Past[] };
export type SessionEntry = { id: string; title: string; modified: number };
export type Local = { provider: string; models: string[] };
export type Mode = "ask" | "allow" | "read";
export type Choice = "once" | "always" | "deny";

export interface Backend {
  getSetup(): Promise<Setup | null>;
  connect(setup: Setup, key: string | null): Promise<Opened>;
  openSession(mode: Mode, id: string | null): Promise<Opened>;
  listSessions(): Promise<SessionEntry[]>;
  send(task: string): Promise<void>;
  answer(id: number, choice: Choice, reason: string | null): Promise<void>;
  cancel(): Promise<void>;
  undo(): Promise<void>;
  pickFolder(): Promise<string | null>;
  listModels(provider: string, custom: string | null, key: string | null): Promise<string[]>;
  detectLocal(): Promise<Local[]>;
  subscribe(handler: (event: Event) => void): Promise<() => void>;
}

const tauri: Backend = {
  getSetup: () => invoke("get_setup"),
  connect: (setup, key) => invoke("connect", { setup, key }),
  openSession: (mode, id) => invoke("open_session", { mode, id }),
  listSessions: () => invoke("list_sessions"),
  send: (task) => invoke("send", { task }),
  answer: (id, choice, reason) => invoke("answer", { id, choice, reason }),
  cancel: () => invoke("cancel"),
  undo: () => invoke("undo"),
  pickFolder: () => invoke("pick_folder"),
  listModels: (provider, custom, key) => invoke("list_models", { provider, custom, key }),
  detectLocal: () => invoke("detect_local"),
  subscribe: (handler) => listen<Event>("whim", (e) => handler(e.payload)),
};

export const inApp = isTauri();
export const backend: Backend = inApp ? tauri : demo;

export const windowControls = {
  minimize: () => inApp && getCurrentWindow().minimize(),
  maximize: () => inApp && getCurrentWindow().toggleMaximize(),
  close: () => inApp && getCurrentWindow().close(),
};
