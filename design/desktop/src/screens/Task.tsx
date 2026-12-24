import {
  ArrowUpIcon,
  CaretDownIcon,
  CaretRightIcon,
  CheckCircleIcon,
  FileTextIcon,
  GitBranchIcon,
  GitDiffIcon,
  PencilSimpleIcon,
  PlusIcon,
  ShieldCheckIcon,
  TerminalIcon,
} from "@phosphor-icons/react";
import { type ReactNode, useState } from "react";
import { Button } from "@/registry/default/ui/button";
import { Collapsible, CollapsiblePanel, CollapsibleTrigger } from "@/registry/default/ui/collapsible";
import { Menu, MenuPopup, MenuRadioGroup, MenuRadioItem, MenuTrigger } from "@/registry/default/ui/menu";
import { Tooltip, TooltipPopup, TooltipTrigger } from "@/registry/default/ui/tooltip";
import { Changes } from "../ui/Changes";
import { IconButton } from "../ui/IconButton";
import { Sidebar } from "../ui/Sidebar";
import { TitleBar } from "../ui/Window";

function Said({ children }: { children: ReactNode }) {
  return <p className="ml-auto max-w-[80%] rounded-2xl bg-muted px-4 py-2 select-text">{children}</p>;
}

function Step({ icon, children, detail }: { icon: ReactNode; children: ReactNode; detail?: ReactNode }) {
  return (
    <Collapsible>
      <CollapsibleTrigger className="group flex h-6 items-center gap-2 text-muted-foreground hover:text-foreground">
        {icon}
        <span>{children}</span>
        <CaretRightIcon size={12} className="group-data-panel-open:rotate-90" />
      </CollapsibleTrigger>
      <CollapsiblePanel>
        <div className="mt-1 ml-2 border-l border-border pl-4 font-mono text-[12px] leading-5 text-muted-foreground">{detail}</div>
      </CollapsiblePanel>
    </Collapsible>
  );
}

type Answer = "waiting" | "once" | "always" | "denied";

function Approval({ onAnswer }: { onAnswer: (a: Answer) => void }) {
  return (
    <div className="rounded-2xl bg-muted p-2">
      <div className="flex items-center gap-2 px-2 pt-1 pb-2.5 font-medium">
        <TerminalIcon size={16} />
        Run this command?
      </div>
      {/* Outer radius 18, gap 8, inner radius 10: concentric. */}
      <pre className="rounded-lg bg-background px-3 py-2.5 font-mono text-[12.5px]"><code>cargo test --test invoice</code></pre>
      <div className="flex items-center gap-2 pt-2">
        <Button variant="ghost" onClick={() => onAnswer("denied")}>Deny</Button>
        <Button variant="ghost" className="ml-auto" onClick={() => onAnswer("always")}>Always allow cargo test</Button>
        <Button className="key-action" onClick={() => onAnswer("once")}>Allow once</Button>
      </div>
    </div>
  );
}

const MODES = ["Ask first", "Allow all", "Read only"];

function Composer({ waiting }: { waiting: boolean }) {
  const [text, setText] = useState("");
  const [mode, setMode] = useState(MODES[0]);
  return (
    <form className="rounded-2xl bg-muted p-2" onSubmit={(e) => { e.preventDefault(); setText(""); }}>
      <textarea
        value={text}
        onChange={(e) => setText(e.target.value)}
        rows={1}
        aria-label="Message"
        placeholder={waiting ? "Or tell Whim what to do instead" : "Ask for a change"}
        className="block w-full resize-none bg-transparent px-2 py-1.5 outline-none placeholder:text-muted-foreground field-sizing-content max-h-40"
      />
      <div className="mt-1 flex items-center gap-1">
        <IconButton label="Attach an image or file"><PlusIcon /></IconButton>
        <Menu>
          <MenuTrigger render={<Button variant="ghost" size="sm" />}>
            <ShieldCheckIcon /> {mode}
          </MenuTrigger>
          <MenuPopup align="start" side="top">
            <MenuRadioGroup value={mode} onValueChange={setMode}>
              {MODES.map((m) => <MenuRadioItem key={m} value={m}>{m}</MenuRadioItem>)}
            </MenuRadioGroup>
          </MenuPopup>
        </Menu>
        <div className="ml-auto flex items-center gap-1">
          <Button variant="ghost" size="sm">
            Qwen3 Coder <span className="font-normal text-muted-foreground">Medium</span>
            <CaretDownIcon />
          </Button>
          <Tooltip>
            <TooltipTrigger render={<button type="button" aria-label="Context 34% full" className="grid size-7 place-items-center" />}>
              <svg width="16" height="16" viewBox="0 0 16 16" fill="none" strokeWidth="2" className="-rotate-90" aria-hidden>
                <circle cx="8" cy="8" r="6" className="stroke-foreground/15" />
                <circle cx="8" cy="8" r="6" className="stroke-foreground/70" strokeLinecap="round" pathLength="100" strokeDasharray="34 100" />
              </svg>
            </TooltipTrigger>
            <TooltipPopup>Context 34% full</TooltipPopup>
          </Tooltip>
          <Button type="submit" size="icon-sm" aria-label="Send" disabled={!text.trim()} className="key-action rounded-full before:rounded-full">
            <ArrowUpIcon weight="bold" />
          </Button>
        </div>
      </div>
    </form>
  );
}

export function Task() {
  const [answer, setAnswer] = useState<Answer>("waiting");
  const [changes, setChanges] = useState(true);
  const [sidebar, setSidebar] = useState(true);
  return (
    <div className="flex h-full flex-col overflow-hidden bg-frame">
      <TitleBar>
        <IconButton label={sidebar ? "Hide sidebar" : "Show sidebar"} onClick={() => setSidebar(!sidebar)}>
          {/* Phosphor's sidebar shape with rounder corners. */}
          <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.25"><rect x="1.75" y="2.75" width="12.500" height="10.500" rx="3.25" /><path d="M6 3v10" /></svg>
        </IconButton>
      </TitleBar>
      <div className="flex min-h-0 flex-1">
        {sidebar && <Sidebar waiting={answer === "waiting"} />}
        <main className={`${sidebar ? "" : "ml-2 "}mr-2 mb-2 flex min-w-0 flex-1 overflow-hidden rounded-[18px] bg-background text-[14px] leading-[22px]`}>
          <div className="flex min-w-0 flex-1 flex-col">
            <div className="flex h-12 shrink-0 items-center gap-3 px-4">
              <h1 className="text-[13px] font-medium">Fix invoice rounding</h1>
              <span className="flex items-center gap-1.5 text-[13px] text-muted-foreground"><GitBranchIcon size={14} />fix/rounding</span>
              {!changes && <IconButton label="Show changes" className="ml-auto" onClick={() => setChanges(true)}><GitDiffIcon /></IconButton>}
            </div>
            <div className="flex min-h-0 flex-1 flex-col justify-end overflow-hidden">
              <div className="mx-auto flex w-full max-w-[680px] flex-col gap-4 px-6 pb-6">
                <Said>Invoice totals are a cent off when a discount applies. Find out why and fix it.</Said>
                <Step icon={<FileTextIcon size={16} />} detail={<>src/invoice.rs<br />src/money.rs<br />tests/invoice.rs</>}>Read 3 files, searched once</Step>
                <p className="select-text">Each line was rounded after the discount, so the rounding error added up. <code className="rounded bg-muted px-1 py-0.5 font-mono text-[12.5px]">total()</code> now adds exact amounts and rounds once.</p>
                <div className="flex flex-col gap-1">
                  <Step icon={<PencilSimpleIcon size={16} />} detail="+6 −4">Edited src/invoice.rs</Step>
                  <Step icon={<TerminalIcon size={16} />} detail={<>test result: ok. 14 passed; 0 failed</>}>Ran cargo test</Step>
                </div>
                {/* Whim's own check, kept apart from what the model claims. */}
                <div className="flex w-fit items-center gap-2 rounded-full bg-emerald-500/10 py-1.5 pr-3.5 pl-2.5 text-[13px]">
                  <CheckCircleIcon size={18} weight="fill" className="text-emerald-600 dark:text-emerald-400" />
                  <span className="font-medium">Verified</span>
                  <span className="text-muted-foreground">cargo test passed after the last edit</span>
                </div>
                <Said>Add a regression test for the three-line case.</Said>
                <Step icon={<PencilSimpleIcon size={16} />} detail="+11">Edited tests/invoice.rs</Step>
                {answer !== "waiting" && (
                  <Step icon={<TerminalIcon size={16} />} detail="cargo test --test invoice">{answer === "denied" ? "Command denied" : "Running cargo test"}</Step>
                )}
              </div>
            </div>
            <div className="mx-auto flex w-full max-w-[680px] flex-col gap-2 px-6 pb-4">
              {answer === "waiting" && <Approval onAnswer={setAnswer} />}
              <Composer waiting={answer === "waiting"} />
            </div>
          </div>
          {changes && <Changes onClose={() => setChanges(false)} />}
        </main>
      </div>
    </div>
  );
}
