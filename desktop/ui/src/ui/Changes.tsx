import { ArrowCounterClockwiseIcon, CaretDownIcon, XIcon } from "@phosphor-icons/react";
import { type ReactNode } from "react";
import type { FileDiff } from "../api";
import { Button } from "@/registry/default/ui/button";
import { Collapsible, CollapsiblePanel, CollapsibleTrigger } from "@/registry/default/ui/collapsible";
import { Tooltip, TooltipPopup, TooltipTrigger } from "@/registry/default/ui/tooltip";
import { IconButton } from "./IconButton";

function Count({ added, removed }: { added: number; removed: number }) {
  return (
    <span className="flex gap-1.5 text-xs tabular-nums">
      <span className="text-emerald-700 dark:text-emerald-400">+{added}</span>
      {removed > 0 && <span className="text-red-600 dark:text-red-400">−{removed}</span>}
    </span>
  );
}

// A light touch that reads well for Rust and similar languages; not a parser.
const TOKENS = /(\/\/.*$)|("[^"]*")|\b(impl|pub|fn|let|self|use|mut)\b|\b(\d+(?:\.\d+)?)\b/g;
const COLOURS = ["text-muted-foreground", "text-emerald-700 dark:text-emerald-300", "text-violet-700 dark:text-violet-300", "text-amber-700 dark:text-amber-300"];

function highlight(text: string): ReactNode[] {
  const out: ReactNode[] = [];
  let last = 0;
  for (const m of text.matchAll(TOKENS)) {
    const kind = m.slice(1).findIndex(Boolean);
    out.push(text.slice(last, m.index), <span key={m.index} className={COLOURS[kind]}>{m[0]}</span>);
    last = m.index + m[0].length;
  }
  out.push(text.slice(last));
  return out;
}

const TINT = {
  "+": "bg-emerald-500/10 dark:bg-emerald-400/10",
  "-": "bg-red-500/[0.09] dark:bg-red-400/10",
  " ": "",
  "@": "",
};

export function Changes({ files, busy, onUndo, onClose }: { files: Record<string, FileDiff>; busy: boolean; onUndo: () => void; onClose: () => void }) {
  const list = Object.entries(files);
  const sum = (key: "added" | "removed") => list.reduce((n, [, f]) => n + f[key], 0);
  return (
    <aside className="flex w-[min(560px,45%)] shrink-0 flex-col border-l border-border">
      <div className="flex h-12 shrink-0 items-center gap-2 px-3 pl-4">
        <h2 className="text-[13px] font-medium">Changes</h2>
        <Count added={sum("added")} removed={sum("removed")} />
        <div className="ml-auto flex items-center gap-1">
          <Tooltip>
            <TooltipTrigger render={<Button variant="ghost" size="sm" disabled={busy || list.length === 0} onClick={onUndo} />}>
              <ArrowCounterClockwiseIcon /> Undo
            </TooltipTrigger>
            <TooltipPopup>Restores the files the last task edited, not what commands changed</TooltipPopup>
          </Tooltip>
          <IconButton label="Close changes" onClick={onClose}><XIcon /></IconButton>
        </div>
      </div>
      <div className="flex min-h-0 flex-col gap-2 overflow-auto px-2 pb-2">
        {list.map(([path, file]) => (
          <Collapsible key={path} defaultOpen className="shrink-0 overflow-hidden rounded-lg bg-muted">
            <CollapsibleTrigger className="group flex h-9 w-full items-center gap-2 px-3 text-[13px]">
              <span className="truncate font-medium">{path}</span>
              <Count added={file.added} removed={file.removed} />
              <CaretDownIcon size={14} className="ml-auto text-muted-foreground group-not-data-panel-open:-rotate-90" />
            </CollapsibleTrigger>
            <CollapsiblePanel>
              <pre className="overflow-x-auto pb-2 font-mono text-[12px] leading-[20px]">
                {file.lines.map(({ kind, number, text }, i) => (
                  <div key={i} className={`flex ${TINT[kind]}`}>
                    <span className="w-10 shrink-0 pr-2 text-right text-muted-foreground/70 select-none">{kind === "@" ? "⋯" : number}</span>
                    <span className="w-4 shrink-0 text-muted-foreground select-none">{kind === "-" ? "−" : kind === "+" ? "+" : ""}</span>
                    <code className="whitespace-pre">{kind === "@" ? "" : highlight(text)}</code>
                  </div>
                ))}
              </pre>
            </CollapsiblePanel>
          </Collapsible>
        ))}
      </div>
    </aside>
  );
}
