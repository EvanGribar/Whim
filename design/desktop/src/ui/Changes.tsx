import { ArrowCounterClockwiseIcon, CaretDownIcon, XIcon } from "@phosphor-icons/react";
import { type ReactNode, useState } from "react";
import { Button } from "@/registry/default/ui/button";
import { Collapsible, CollapsiblePanel, CollapsibleTrigger } from "@/registry/default/ui/collapsible";
import { Tooltip, TooltipPopup, TooltipTrigger } from "@/registry/default/ui/tooltip";
import { IconButton } from "./IconButton";

type Line = [kind: " " | "+" | "-" | "@", number: number, text: string];

const FILES: { path: string; added: number; removed: number; lines: Line[] }[] = [
  {
    path: "src/invoice.rs",
    added: 6,
    removed: 4,
    lines: [
      [" ", 38, "impl Invoice {"],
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
      [" ", 48, ""],
      [" ", 49, "    fn rate(&self) -> Decimal {"],
      [" ", 50, "        Decimal::ONE - self.discount"],
      [" ", 51, "    }"],
    ],
  },
  {
    path: "tests/invoice.rs",
    added: 11,
    removed: 0,
    lines: [
      [" ", 24, "}"],
      ["+", 25, ""],
      ["+", 26, "#[test]"],
      ["+", 27, "fn discount_rounds_once_across_three_lines() {"],
      ["+", 28, "    let invoice = Invoice::new(dec!(0.15))"],
      ["+", 29, "        .line(\"Design review\", dec!(0.10))"],
      ["+", 30, "        .line(\"Hosting\", dec!(0.10))"],
      ["+", 31, "        .line(\"Support\", dec!(0.10));"],
      ["+", 32, ""],
      ["+", 33, "    // 30 cents less 15% is 25.5, rounded once."],
      ["+", 34, "    assert_eq!(invoice.total(), 26);"],
      ["+", 35, "}"],
    ],
  },
];

function Count({ added, removed }: { added: number; removed: number }) {
  return (
    <span className="flex gap-1.5 text-xs tabular-nums">
      <span className="text-emerald-700 dark:text-emerald-400">+{added}</span>
      {removed > 0 && <span className="text-red-600 dark:text-red-400">−{removed}</span>}
    </span>
  );
}

// Enough for the sample Rust; the app will need a real highlighter.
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

export function Changes({ onClose }: { onClose: () => void }) {
  const [undone, setUndone] = useState(false);
  return (
    <aside className="flex w-[560px] shrink-0 flex-col border-l border-border">
      <div className="flex h-12 shrink-0 items-center gap-2 px-3 pl-4">
        <h2 className="text-[13px] font-medium">Changes</h2>
        <Count added={17} removed={4} />
        <div className="ml-auto flex items-center gap-1">
          <Tooltip>
            <TooltipTrigger render={<Button variant="ghost" size="sm" onClick={() => setUndone(!undone)} />}>
              <ArrowCounterClockwiseIcon /> {undone ? "Redo" : "Undo"}
            </TooltipTrigger>
            <TooltipPopup>Restores files Whim edited, not what commands changed</TooltipPopup>
          </Tooltip>
          <IconButton label="Close changes" onClick={onClose}><XIcon /></IconButton>
        </div>
      </div>
      <div className={`flex min-h-0 flex-col gap-2 overflow-auto px-2 pb-2 ${undone ? "opacity-40" : ""}`}>
        {FILES.map((file) => (
          <Collapsible key={file.path} defaultOpen className="shrink-0 overflow-hidden rounded-lg bg-muted">
            <CollapsibleTrigger className="group flex h-9 w-full items-center gap-2 px-3 text-[13px]">
              <span className="font-medium">{file.path}</span>
              <Count added={file.added} removed={file.removed} />
              <CaretDownIcon size={14} className="ml-auto text-muted-foreground group-not-data-panel-open:-rotate-90" />
            </CollapsibleTrigger>
            <CollapsiblePanel>
              <pre className="pb-2 font-mono text-[12px] leading-[20px]">
                {file.lines.map(([kind, n, text], i) => (
                  <div key={i} className={`flex ${TINT[kind]}`}>
                    <span className="w-10 shrink-0 pr-2 text-right text-muted-foreground/70 select-none">{n}</span>
                    <span className="w-4 shrink-0 text-muted-foreground select-none">{kind === "-" ? "−" : kind.trim()}</span>
                    <code className="whitespace-pre">{highlight(text)}</code>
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
