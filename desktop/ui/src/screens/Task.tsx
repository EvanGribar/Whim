import {
  ArrowUpIcon,
  CaretRightIcon,
  CheckCircleIcon,
  FileTextIcon,
  GitDiffIcon,
  ImageIcon,
  PaperclipIcon,
  PencilSimpleIcon,
  ShieldCheckIcon,
  StopIcon,
  TerminalIcon,
  WarningCircleIcon,
  XIcon,
  XCircleIcon,
} from "@phosphor-icons/react";
import { useEffect, useRef, useState } from "react";
import { Button } from "@/registry/default/ui/button";
import { Collapsible, CollapsiblePanel, CollapsibleTrigger } from "@/registry/default/ui/collapsible";
import { Menu, MenuItem, MenuPopup, MenuRadioGroup, MenuRadioItem, MenuTrigger } from "@/registry/default/ui/menu";
import { Tooltip, TooltipPopup, TooltipTrigger } from "@/registry/default/ui/tooltip";
import type { Choice, Image, Mode, SessionEntry, Setup, Verification } from "../api";
import { type Attachment, MAX_IMAGES, readImages } from "../attachments";
import { EFFORTS, type Preferences } from "../preferences";
import type { Approval, Item, Session } from "../session";
import { Changes } from "../ui/Changes";
import { IconButton } from "../ui/IconButton";
import { Prose } from "../ui/Prose";
import { Sidebar } from "../ui/Sidebar";
import { TitleBar } from "../ui/Window";

function Tool({ item, running }: { item: Extract<Item, { kind: "tool" }>; running: boolean }) {
  const Icon = item.summary.startsWith("$") ? TerminalIcon : /^(edit|write) /.test(item.summary) ? PencilSimpleIcon : FileTextIcon;
  return (
    <Collapsible>
      <CollapsibleTrigger disabled={!item.result} className="group flex h-6 max-w-full items-center gap-2 text-muted-foreground hover:text-foreground">
        {item.ok === false ? <XCircleIcon size={16} className="shrink-0 text-red-600" /> : <Icon size={16} className="shrink-0" />}
        <span className={`truncate ${running && item.ok === undefined ? "animate-pulse" : ""}`}>{item.summary}</span>
        {item.result && <CaretRightIcon size={12} className="shrink-0 group-data-panel-open:rotate-90" />}
      </CollapsibleTrigger>
      <CollapsiblePanel>
        <div className="mt-1 ml-2 border-l border-border pl-4 font-mono text-[12px] leading-5 text-muted-foreground select-text">{item.result}</div>
      </CollapsiblePanel>
    </Collapsible>
  );
}

const CHECKS = {
  verified: { label: "Verified", Icon: CheckCircleIcon, tint: "bg-emerald-500/10", ink: "text-emerald-600 dark:text-emerald-400" },
  unverified: { label: "Unverified", Icon: WarningCircleIcon, tint: "bg-amber-500/10", ink: "text-amber-600 dark:text-amber-400" },
  failed: { label: "Failed", Icon: XCircleIcon, tint: "bg-red-500/10", ink: "text-red-600 dark:text-red-400" },
  no_changes: { label: "No changes", Icon: CheckCircleIcon, tint: "bg-muted", ink: "text-muted-foreground" },
};

/** Whim's own check, kept apart from what the model claims. */
function Check({ verification }: { verification: Verification }) {
  const { label, Icon, tint, ink } = CHECKS[verification.status];
  return (
    <div className={`flex w-fit max-w-full items-center gap-2 rounded-2xl py-1.5 pr-3.5 pl-2.5 text-[13px] ${tint}`}>
      <Icon size={18} weight="fill" className={`shrink-0 ${ink}`} />
      <span className="font-medium">{label}</span>
      <span className="text-muted-foreground">{verification.reason}</span>
    </div>
  );
}

function Ask({ approval, onAnswer }: { approval: Approval; onAnswer: (choice: Choice) => void }) {
  const exec = approval.capability === "exec";
  const always = approval.prefixes.length ? `Always allow ${approval.prefixes.join(" and ")}` : "Always allow";
  return (
    <div className="rounded-2xl bg-muted p-2">
      <div className="flex items-center gap-2 px-2 pt-1 pb-2.5 font-medium">
        {exec ? <TerminalIcon size={16} /> : <PencilSimpleIcon size={16} />}
        {exec ? "Run this command?" : approval.capability === "write" ? "Change this file?" : `Use ${approval.tool}?`}
      </div>
      {/* Outer radius 18, gap 8, inner radius 10: concentric. */}
      <pre className="max-h-48 overflow-auto rounded-lg bg-background px-3 py-2.5 font-mono text-[12.5px] whitespace-pre-wrap">
        <code>{approval.detail}</code>
        {approval.diff?.lines.map((l, i) => (
          <div key={i} className={l.kind === "+" ? "bg-emerald-500/10" : l.kind === "-" ? "bg-red-500/10" : "text-muted-foreground"}>
            {l.kind === "@" ? "⋯" : `${l.kind} ${l.text}`}
          </div>
        ))}
      </pre>
      <div className="flex items-center gap-2 pt-2">
        <Button variant="ghost" onClick={() => onAnswer("deny")}>Deny</Button>
        <Button variant="ghost" className="ml-auto min-w-0 shrink" onClick={() => onAnswer("always")}><span className="truncate">{always}</span></Button>
        <Button className="key-action" onClick={() => onAnswer("once")}>Allow once</Button>
      </div>
    </div>
  );
}

const MODES: Record<Mode, string> = { ask: "Ask first", allow: "Allow all", read: "Read only" };

function Composer({
  session,
  model,
  mode,
  preferences,
  attachments,
  onAttach,
  onRemove,
  onClear,
  onPreferences,
  onMode,
  onSend,
  onCompact,
  onStop,
  onSettings,
}: {
  session: Session;
  model: string;
  mode: Mode;
  preferences: Preferences;
  attachments: Attachment[];
  onAttach: (files: Iterable<File>) => void;
  onRemove: (index: number) => void;
  onClear: () => void;
  onPreferences: (preferences: Preferences) => void;
  onMode: (mode: Mode) => void;
  onSend: (text: string, images: Image[]) => Promise<boolean>;
  onCompact: () => void;
  onStop: () => void;
  onSettings: () => void;
}) {
  const [text, setText] = useState("");
  const [editingCheck, setEditingCheck] = useState(false);
  const picker = useRef<HTMLInputElement>(null);
  const waiting = session.approval !== null;
  const canSend = text.trim() !== "" && (!session.busy || waiting);
  const check = preferences.check;
  const submit = async () => {
    if (!canSend) return;
    const sent = text;
    setText("");
    // An answer to an approval carries no images, so they stay for the next task.
    const images = waiting || /^\/compact(\s|$)/.test(sent.trim()) ? [] : attachments;
    if (await onSend(sent, images.map(({ name, data }) => ({ name, data })))) {
      if (images.length) onClear();
    } else {
      setText((now) => now || sent);
    }
  };
  return (
    <form className="rounded-2xl bg-muted p-2" onSubmit={(e) => { e.preventDefault(); submit(); }}>
      {attachments.length > 0 && (
        <ul className="flex flex-wrap gap-2 px-1 pt-1 pb-2" aria-label="Attached images">
          {attachments.map((a, i) => (
            <li key={i} className="flex h-11 items-center gap-2 rounded-lg bg-background py-1 pr-1 pl-1 text-[12.5px]">
              <img src={a.url} alt="" className="size-9 rounded-md object-cover" />
              <span className="max-w-40 truncate">{a.name}</span>
              <IconButton type="button" size="icon-xs" label={`Remove ${a.name}`} onClick={() => onRemove(i)}><XIcon /></IconButton>
            </li>
          ))}
        </ul>
      )}
      <textarea
        value={text}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
            e.preventDefault();
            submit();
          }
        }}
        onPaste={(e) => {
          if (e.clipboardData.files.length) {
            e.preventDefault();
            onAttach(e.clipboardData.files);
          }
        }}
        rows={1}
        aria-label="Message"
        placeholder={waiting ? "Or tell Whim what to do instead" : "Ask for a change"}
        className="block w-full resize-none bg-transparent px-2 py-1.5 outline-none placeholder:text-muted-foreground field-sizing-content max-h-40"
      />
      {editingCheck && (
        <label className="mt-1 flex items-center gap-2 rounded-lg bg-background py-1 pr-1 pl-2.5 text-[12.5px]">
          <span className="shrink-0 text-muted-foreground">Run after each task until it passes</span>
          <input
            autoFocus
            value={check}
            onChange={(e) => onPreferences({ ...preferences, check: e.target.value })}
            onKeyDown={(e) => {
              if (e.key === "Enter" || e.key === "Escape") {
                e.preventDefault();
                setEditingCheck(false);
              }
            }}
            aria-label="Check command"
            placeholder="cargo test"
            className="min-w-0 flex-1 bg-transparent font-mono outline-none placeholder:text-muted-foreground/60"
          />
          <IconButton type="button" size="icon-xs" label="Remove check" onClick={() => { onPreferences({ ...preferences, check: "" }); setEditingCheck(false); }}><XIcon /></IconButton>
        </label>
      )}
      <div className="mt-1 flex flex-wrap items-center gap-1">
        <input
          ref={picker}
          type="file"
          accept="image/png,image/jpeg,image/gif,image/webp"
          multiple
          hidden
          onChange={(e) => {
            onAttach(e.target.files ?? []);
            e.target.value = "";
          }}
        />
        <IconButton type="button" label="Attach images" disabled={attachments.length >= MAX_IMAGES} onClick={() => picker.current?.click()}><PaperclipIcon /></IconButton>
        <Menu>
          <MenuTrigger render={<Button variant="ghost" size="sm" disabled={session.busy} />}>
            <ShieldCheckIcon /> {MODES[mode]}
          </MenuTrigger>
          <MenuPopup align="start" side="top">
            <MenuRadioGroup value={mode} onValueChange={onMode}>
              {Object.entries(MODES).map(([value, label]) => <MenuRadioItem key={value} value={value}>{label}</MenuRadioItem>)}
            </MenuRadioGroup>
          </MenuPopup>
        </Menu>
        <Button type="button" variant="ghost" size="sm" className="max-w-44 min-w-0 shrink" aria-expanded={editingCheck} onClick={() => setEditingCheck(!editingCheck)}>
          <CheckCircleIcon /> <span className="truncate">{check.trim() && !editingCheck ? <code className="font-mono text-[12px]">{check.trim()}</code> : "Check"}</span>
        </Button>
        <div className="ml-auto flex min-w-0 items-center gap-1">
          <Button variant="ghost" size="sm" className="max-w-56 min-w-0 shrink" disabled={session.busy} onClick={onSettings}>
            <span className="truncate">{model}</span>
          </Button>
          <Menu>
            <MenuTrigger render={<Button variant="ghost" size="sm" disabled={session.busy} aria-label="Reasoning effort" />}>
              <span className="text-muted-foreground">{preferences.effort ? EFFORTS[preferences.effort] : "Effort"}</span>
            </MenuTrigger>
            <MenuPopup align="end" side="top">
              <MenuRadioGroup value={preferences.effort ?? ""} onValueChange={(v: string) => onPreferences({ ...preferences, effort: v || null })}>
                <MenuRadioItem value="">Default effort</MenuRadioItem>
                {Object.entries(EFFORTS).map(([value, label]) => <MenuRadioItem key={value} value={value}>{label}</MenuRadioItem>)}
              </MenuRadioGroup>
            </MenuPopup>
          </Menu>
          <Menu>
            <MenuTrigger render={<button type="button" aria-label={`Context ${session.context}% full`} className="grid size-7 shrink-0 place-items-center rounded-md hover:bg-accent" />}>
              <svg width="16" height="16" viewBox="0 0 16 16" fill="none" strokeWidth="2" className="-rotate-90" aria-hidden>
                <circle cx="8" cy="8" r="6" className="stroke-foreground/15" />
                <circle cx="8" cy="8" r="6" className="stroke-foreground/70" pathLength="100" strokeDasharray={`${session.context} 100`} />
              </svg>
            </MenuTrigger>
            <MenuPopup align="end" side="top">
              <p className="px-2 py-1 text-[12px] text-muted-foreground">Context {session.context}% full</p>
              <MenuItem disabled={session.busy || !session.items.some((i) => i.kind === "text" || i.kind === "tool")} onClick={onCompact}>Compact conversation</MenuItem>
            </MenuPopup>
          </Menu>
          {session.busy && !canSend ? (
            <Button type="button" size="icon-sm" aria-label="Stop" onClick={onStop} className="key-action rounded-full before:rounded-full">
              <StopIcon weight="fill" />
            </Button>
          ) : (
            <Button type="submit" size="icon-sm" aria-label="Send" disabled={!canSend} className="key-action rounded-full before:rounded-full">
              <ArrowUpIcon weight="bold" />
            </Button>
          )}
        </div>
      </div>
    </form>
  );
}

export function Task({
  setup,
  session,
  sessions,
  current,
  mode,
  onMode,
  preferences,
  onPreferences,
  onSend,
  onCompact,
  onAnswer,
  onStop,
  onUndo,
  onNew,
  onOpen,
  onSettings,
}: {
  setup: Setup;
  session: Session;
  sessions: SessionEntry[];
  current: string;
  mode: Mode;
  onMode: (mode: Mode) => void;
  preferences: Preferences;
  onPreferences: (preferences: Preferences) => void;
  onSend: (text: string, images: Image[]) => Promise<boolean>;
  onCompact: () => void;
  onAnswer: (choice: Choice) => void;
  onStop: () => void;
  onUndo: () => void;
  onNew: () => void;
  onOpen: (id: string) => void;
  onSettings: () => void;
}) {
  const [changes, setChanges] = useState(true);
  const [sidebar, setSidebar] = useState(true);
  const end = useRef<HTMLDivElement>(null);
  const [attachments, setAttachments] = useState<Attachment[]>([]);
  const [refused, setRefused] = useState("");
  const attach = async (files: Iterable<File>) => {
    const { images, problem } = await readImages(Array.from(files));
    setRefused(problem ?? (attachments.length + images.length > MAX_IMAGES ? `At most ${MAX_IMAGES} images at once.` : ""));
    setAttachments((now) => [...now, ...images].slice(0, MAX_IMAGES));
  };
  useEffect(() => {
    // Braces matter: newer web views return a promise here, which React would call as a cleanup.
    end.current?.scrollIntoView({ block: "end" });
  }, [session.items, session.approval]);
  const project = setup.folder.split(/[\\/]/).filter(Boolean).at(-1) ?? setup.folder;
  const title = sessions.find((s) => s.id === current)?.title ?? "New task";
  const changed = Object.keys(session.changes).length > 0;
  return (
    <div className="flex h-full flex-col overflow-hidden bg-frame">
      <TitleBar>
        <IconButton label={sidebar ? "Hide sidebar" : "Show sidebar"} onClick={() => setSidebar(!sidebar)}>
          {/* Phosphor's sidebar shape with rounder corners. */}
          <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.25"><rect x="1.75" y="2.75" width="12.500" height="10.500" rx="3.25" /><path d="M6 3v10" /></svg>
        </IconButton>
      </TitleBar>
      <div className="flex min-h-0 flex-1">
        {sidebar && (
          <Sidebar project={project} sessions={sessions} current={current} waiting={session.approval !== null} busy={session.busy} onNew={onNew} onOpen={onOpen} onSettings={onSettings} />
        )}
        <main className={`${sidebar ? "" : "ml-2 "}mr-2 mb-2 flex min-w-0 flex-1 overflow-hidden rounded-[18px] bg-background text-[14px] leading-[22px]`}>
          <div
            className="flex min-w-0 flex-1 flex-col"
            onDragOver={(e) => e.dataTransfer.types.includes("Files") && e.preventDefault()}
            onDrop={(e) => {
              if (!e.dataTransfer.files.length) return;
              e.preventDefault();
              attach(e.dataTransfer.files);
            }}
          >
            <div className="flex h-12 shrink-0 items-center gap-3 px-4">
              <h1 className="truncate text-[13px] font-medium">{title}</h1>
              {changed && !changes && <IconButton label="Show changes" className="ml-auto" onClick={() => setChanges(true)}><GitDiffIcon /></IconButton>}
            </div>
            <div className="min-h-0 flex-1 overflow-y-auto">
              <div className="mx-auto flex min-h-full w-full max-w-[680px] flex-col justify-end gap-4 px-6 pb-6">
                {session.items.map((item, i) => {
                  switch (item.kind) {
                    case "said":
                      return (
                        <div key={i} className="ml-auto max-w-[80%] rounded-2xl bg-muted px-4 py-2 select-text">
                          <p className="whitespace-pre-wrap">{item.text}</p>
                          {item.images.map((name, j) => (
                            <p key={j} className="mt-1 flex items-center gap-1.5 text-[12.5px] text-muted-foreground"><ImageIcon size={14} />{name}</p>
                          ))}
                        </div>
                      );
                    case "text":
                      return <Prose key={i} text={item.text} />;
                    case "tool":
                      return <Tool key={i} item={item} running={session.busy} />;
                    case "check":
                      return <Check key={i} verification={item.verification} />;
                    case "notice":
                      return <p key={i} className="text-[13px] text-muted-foreground select-text">{item.text}</p>;
                  }
                })}
                {session.busy && !session.approval && session.items.at(-1)?.kind !== "tool" && (
                  <p className="animate-pulse text-muted-foreground">Working…</p>
                )}
                <div ref={end} />
              </div>
            </div>
            <div className="mx-auto flex w-full max-w-[680px] flex-col gap-2 px-6 pb-4">
              {session.approval && <Ask approval={session.approval} onAnswer={onAnswer} />}
              {refused && <p role="alert" className="text-[13px] text-muted-foreground">{refused}</p>}
              <Composer
                session={session}
                model={setup.model}
                mode={mode}
                preferences={preferences}
                attachments={attachments}
                onAttach={attach}
                onRemove={(i) => { setRefused(""); setAttachments((now) => now.filter((_, n) => n !== i)); }}
                onClear={() => { setRefused(""); setAttachments([]); }}
                onPreferences={onPreferences}
                onMode={onMode}
                onSend={onSend}
                onCompact={onCompact}
                onStop={onStop}
                onSettings={onSettings}
              />
            </div>
          </div>
          {changes && changed && <Changes files={session.changes} busy={session.busy} onUndo={onUndo} onClose={() => setChanges(false)} />}
        </main>
      </div>
    </div>
  );
}
