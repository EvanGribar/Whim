import { CheckCircleIcon, EyeIcon, EyeSlashIcon, FolderSimpleIcon, LockSimpleIcon } from "@phosphor-icons/react";
import { type ReactNode, useState } from "react";
import { Button } from "@/registry/default/ui/button";
import { InputGroup, InputGroupAddon, InputGroupInput } from "@/registry/default/ui/input-group";
import { Select, SelectItem, SelectPopup, SelectTrigger, SelectValue } from "@/registry/default/ui/select";
import { Tooltip, TooltipPopup, TooltipTrigger } from "@/registry/default/ui/tooltip";
import { IconButton } from "../ui/IconButton";
import { Mark } from "../ui/Mark";
import { TitleBar } from "../ui/Window";

type Where = "local" | "hosted";

// Symmetrical line art: the same frame for both, so neither choice looks preferred.
function Art({ kind, on }: { kind: Where; on: boolean }) {
  const accent = on ? "var(--brand)" : "currentColor";
  return (
    <svg viewBox="0 0 264 112" className="w-full text-foreground/25" fill="none" stroke="currentColor" aria-hidden>
      <path d="M0 26h264M0 86h264M92 0v112M172 0v112" strokeDasharray="2 4" opacity=".5" />
      <rect x="102" y="26" width="60" height="60" rx="16" fill="var(--background)" />
      {kind === "local" ? (
        <>
          {/* A chip: the model lives inside the machine. */}
          <rect x="119" y="43" width="26" height="26" rx="6" stroke={accent} strokeWidth="1.500" />
          <rect x="127" y="51" width="10" height="10" rx="2" fill={accent} stroke="none" />
          <path d="M125 36v7M139 36v7M125 69v7M139 69v7M112 49h7M112 63h7M145 49h7M145 63h7" stroke={accent} strokeWidth="1.500" />
        </>
      ) : (
        <>
          {/* A hub reaching out to providers. */}
          <path d="M102 56H62M162 56h40" stroke={accent} />
          <circle cx="54" cy="56" r="8" fill="var(--background)" />
          <circle cx="210" cy="56" r="8" fill="var(--background)" />
          <circle cx="132" cy="56" r="14" stroke={accent} strokeWidth="1.500" />
          <circle cx="132" cy="56" r="5" fill={accent} stroke="none" />
        </>
      )}
    </svg>
  );
}

function Card({ kind, picked, onPick, title, note }: { kind: Where; picked: Where; onPick: (w: Where) => void; title: string; note: string }) {
  const on = kind === picked;
  return (
    <button
      type="button"
      role="radio"
      aria-checked={on}
      onClick={() => onPick(kind)}
      className={`overflow-hidden rounded-2xl p-2 text-left outline-none ring-inset focus-visible:ring-2 focus-visible:ring-ring ${on ? "bg-muted" : "ring-1 ring-border hover:bg-muted/50"}`}
    >
      <div className={`rounded-lg ${on ? "bg-background" : "bg-muted"}`}><Art kind={kind} on={on} /></div>
      <div className="flex items-center justify-between px-2 pt-3 pb-1.5">
        <span className="flex items-center gap-2 font-medium">
          <span className={`size-3.5 rounded-full ${on ? "border-4 border-foreground bg-background" : "border border-foreground/25"}`} />
          {title}
        </span>
        <span className="text-[13px] text-muted-foreground">{note}</span>
      </div>
    </button>
  );
}

function Field({ label, children }: { label: string; children: ReactNode }) {
  return (
    <label className="grid grid-cols-[96px_1fr] items-center gap-3">
      <span className="text-muted-foreground">{label}</span>
      {children}
    </label>
  );
}

function Pick({ items, label }: { items: string[]; label: string }) {
  return (
    <Select defaultValue={items[0]} key={items[0]}>
      <SelectTrigger aria-label={label}><SelectValue /></SelectTrigger>
      <SelectPopup>{items.map((i) => <SelectItem key={i} value={i}>{i}</SelectItem>)}</SelectPopup>
    </Select>
  );
}

export function Setup() {
  const [where, setWhere] = useState<Where>("hosted");
  const [key, setKey] = useState("sk-or-v1-3f9a2c7b51d84e06");
  const [show, setShow] = useState(false);
  const [folder, setFolder] = useState("C:\\Users\\Maya\\code\\tally");
  return (
    <div className="flex h-full flex-col bg-frame">
      <TitleBar />
      <main className="mx-2 mb-2 grid min-h-0 flex-1 place-items-center rounded-[18px] bg-background text-[14px]">
        <form className="flex w-[560px] flex-col pb-10" onSubmit={(e) => e.preventDefault()}>
          <div className="mx-auto"><Mark size={40} /></div>
          <h1 className="mt-5 mb-8 text-center text-[26px] leading-8 font-semibold tracking-[-0.02em]">Where should your model run?</h1>
          <div role="radiogroup" aria-label="Where the model runs" className="grid grid-cols-2 gap-3">
            <Card kind="local" picked={where} onPick={setWhere} title="On this PC" note="Ollama found" />
            <Card kind="hosted" picked={where} onPick={setWhere} title="Hosted API" note="Bring a key" />
          </div>
          <div className="mt-3 flex flex-col gap-2 rounded-2xl bg-muted p-4">
            {where === "hosted" ? (
              <>
                <Field label="Provider"><Pick label="Provider" items={["OpenRouter", "OpenAI", "Custom endpoint"]} /></Field>
                <Field label="API key">
                  <InputGroup>
                    <InputGroupInput type={show ? "text" : "password"} value={key} onChange={(e) => setKey(e.target.value)} aria-label="API key" />
                    <InputGroupAddon>
                      <Tooltip>
                        <TooltipTrigger render={<span tabIndex={0} aria-label="Kept in Windows Credential Manager" />}><LockSimpleIcon /></TooltipTrigger>
                        <TooltipPopup>Kept in Windows Credential Manager</TooltipPopup>
                      </Tooltip>
                    </InputGroupAddon>
                    <InputGroupAddon align="inline-end">
                      <IconButton size="icon-xs" type="button" label={show ? "Hide key" : "Show key"} onClick={() => setShow(!show)}>{show ? <EyeSlashIcon /> : <EyeIcon />}</IconButton>
                    </InputGroupAddon>
                  </InputGroup>
                </Field>
                <Field label="Model"><Pick label="Model" items={["qwen/qwen3-coder", "openai/gpt-oss-120b"]} /></Field>
              </>
            ) : (
              <>
                <Field label="Server">
                  <span className="flex h-8 items-center gap-2"><CheckCircleIcon size={16} weight="fill" className="text-emerald-600" />Ollama is running on port 11434</span>
                </Field>
                <Field label="Model"><Pick label="Model" items={["qwen3:14b", "qwen3:4b", "gpt-oss:20b"]} /></Field>
              </>
            )}
            <Field label="Folder">
              <Button variant="outline" type="button" className="justify-start font-normal" onClick={() => setFolder("C:\\Users\\Maya\\code\\tally")}>
                <FolderSimpleIcon /> {folder || "Choose a project folder"}
              </Button>
            </Field>
          </div>
          <Button type="submit" size="lg" className="key-action mt-4 self-end px-6" disabled={!folder || (where === "hosted" && !key)}>Start</Button>
        </form>
      </main>
    </div>
  );
}
