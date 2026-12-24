import { CheckCircleIcon, EyeIcon, EyeSlashIcon, FolderSimpleIcon, LockSimpleIcon, XCircleIcon } from "@phosphor-icons/react";
import { type ReactNode, useEffect, useState } from "react";
import { Button } from "@/registry/default/ui/button";
import { InputGroup, InputGroupAddon, InputGroupInput } from "@/registry/default/ui/input-group";
import { Select, SelectItem, SelectPopup, SelectTrigger, SelectValue } from "@/registry/default/ui/select";
import { Tooltip, TooltipPopup, TooltipTrigger } from "@/registry/default/ui/tooltip";
import { backend, type Local, type Opened, type Setup } from "../api";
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
    <div className="grid grid-cols-[96px_1fr] items-center gap-3">
      <span className="text-muted-foreground">{label}</span>
      {children}
    </div>
  );
}

function Pick({ items, value, label, onChange }: { items: Record<string, string>; value: string; label: string; onChange: (v: string) => void }) {
  return (
    <Select value={value} onValueChange={(v) => v && onChange(v)} items={items}>
      <SelectTrigger aria-label={label}><SelectValue /></SelectTrigger>
      <SelectPopup>{Object.entries(items).map(([v, name]) => <SelectItem key={v} value={v}>{name}</SelectItem>)}</SelectPopup>
    </Select>
  );
}

const HOSTED = { openrouter: "OpenRouter", openai: "OpenAI", chatgpt: "ChatGPT plan", custom: "Custom endpoint" };
const LOCAL: Record<string, string> = { ollama: "Ollama", lmstudio: "LM Studio", llamacpp: "llama.cpp", vllm: "vLLM" };

export function SetupScreen({ saved, onDone, onBack }: { saved: Setup | null; onDone: (setup: Setup, opened: Opened) => void; onBack?: () => void }) {
  const wasLocal = saved !== null && saved.provider in LOCAL;
  const [where, setWhere] = useState<Where>(wasLocal ? "local" : "hosted");
  const [hosted, setHosted] = useState(saved && !wasLocal ? saved.provider : "openrouter");
  const [server, setServer] = useState(wasLocal ? saved.provider : "");
  const [url, setUrl] = useState(saved?.base_url ?? "");
  const [model, setModel] = useState(saved?.model ?? "");
  const [key, setKey] = useState("");
  const [show, setShow] = useState(false);
  const [folder, setFolder] = useState(saved?.folder ?? "");
  const [running, setRunning] = useState<Local[] | null>(null);
  const [models, setModels] = useState<string[]>([]);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [account, setAccount] = useState<string | null>(null);
  const [signingIn, setSigningIn] = useState(false);
  const [link, setLink] = useState("");

  useEffect(() => {
    backend.chatgptAccount().then(setAccount, () => {});
  }, []);

  const signIn = async () => {
    setSigningIn(true);
    setError("");
    setLink("");
    try {
      setAccount(await backend.chatgptLogin(setLink));
    } catch (e) {
      setError(String(e));
    } finally {
      setSigningIn(false);
    }
  };

  useEffect(() => {
    backend.detectLocal().then((found) => {
      setRunning(found);
      setServer((s) => s || found[0]?.provider || "");
    });
  }, []);

  const provider = where === "local" ? server : hosted;
  const custom = where === "hosted" && hosted === "custom";
  const plan = where === "hosted" && hosted === "chatgpt";
  const found = running?.find((l) => l.provider === server);

  useEffect(() => {
    setModels([]);
    if (where === "local") return;
    let stale = false;
    // Wait for typing to pause before asking the server.
    const timer = setTimeout(() => {
      backend.listModels(hosted, custom ? url : null, key || null).then((list) => !stale && setModels(list));
    }, 500);
    return () => {
      stale = true;
      clearTimeout(timer);
    };
  }, [where, hosted, custom, url, key, account]);

  const offered = where === "local" ? (found?.models ?? []) : models;
  const ready = !busy && provider !== "" && model.trim() !== "" && folder !== "" && (!custom || url.trim() !== "") && (!plan || account !== null);

  const start = async () => {
    setBusy(true);
    setError("");
    const chosen: Setup = { provider, base_url: custom ? url.trim() : null, model: model.trim(), folder };
    try {
      onDone(chosen, await backend.connect(chosen, where === "hosted" && !plan ? key || null : null));
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const pick = (next: string) => {
    setModel("");
    setHosted(next);
  };

  return (
    <div className="flex h-full flex-col bg-frame">
      <TitleBar />
      <main className="mx-2 mb-2 flex min-h-0 flex-1 overflow-y-auto rounded-[18px] bg-background text-[14px]">
        <form className="m-auto flex w-[560px] max-w-full flex-col px-4 py-6" onSubmit={(e) => { e.preventDefault(); if (ready) start(); }}>
          <div className="mx-auto"><Mark size={40} /></div>
          <h1 className="mt-5 mb-8 text-center text-[26px] leading-8 font-semibold tracking-[-0.02em]">Where should your model run?</h1>
          <div role="radiogroup" aria-label="Where the model runs" className="grid grid-cols-2 gap-3">
            <Card kind="local" picked={where} onPick={(w) => { setModel(""); setWhere(w); }} title="On this PC" note={running?.length ? `${LOCAL[running[0].provider]} found` : ""} />
            <Card kind="hosted" picked={where} onPick={(w) => { setModel(""); setWhere(w); }} title="Hosted API" note="Key or ChatGPT" />
          </div>
          <div className="mt-3 flex flex-col gap-2 rounded-2xl bg-muted p-4">
            {where === "hosted" ? (
              <>
                <Field label="Provider"><Pick label="Provider" items={HOSTED} value={hosted} onChange={pick} /></Field>
                {custom && (
                  <Field label="Address">
                    <InputGroup><InputGroupInput aria-label="Address" placeholder="https://example.com/v1" value={url} onChange={(e) => setUrl(e.target.value)} /></InputGroup>
                  </Field>
                )}
                {plan ? (
                  <Field label="Account">
                    {account !== null ? (
                      <span className="flex min-h-8 items-center gap-2">
                        <CheckCircleIcon size={16} weight="fill" className="shrink-0 text-emerald-600" />
                        <span className="truncate">{account || "Signed in"}</span>
                        <Button variant="ghost" size="sm" type="button" className="ml-auto" onClick={() => backend.chatgptLogout().then(() => setAccount(null), (e) => setError(String(e)))}>Sign out</Button>
                      </span>
                    ) : (
                      <span className="flex items-center gap-2">
                        <Button variant="outline" type="button" loading={signingIn} onClick={signIn}>Continue with ChatGPT</Button>
                        {signingIn && link && <Button variant="ghost" size="sm" type="button" onClick={() => navigator.clipboard.writeText(link)}>Copy sign-in link</Button>}
                      </span>
                    )}
                  </Field>
                ) : (
                <Field label="API key">
                  <InputGroup>
                    <InputGroupInput type={show ? "text" : "password"} value={key} onChange={(e) => setKey(e.target.value)} aria-label="API key" placeholder={saved?.provider === hosted ? "Saved" : ""} />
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
                )}
              </>
            ) : (
              <Field label="Server">
                {running === null ? (
                  <span className="flex h-8 items-center text-muted-foreground">Looking…</span>
                ) : running.length === 0 ? (
                  <span className="flex min-h-8 items-center gap-2"><XCircleIcon size={16} weight="fill" className="shrink-0 text-muted-foreground" />Start Ollama, LM Studio, llama.cpp or vLLM, then reopen this screen</span>
                ) : running.length === 1 ? (
                  <span className="flex h-8 items-center gap-2"><CheckCircleIcon size={16} weight="fill" className="text-emerald-600" />{LOCAL[server]} is running</span>
                ) : (
                  <Pick label="Server" items={Object.fromEntries(running.map((l) => [l.provider, LOCAL[l.provider]]))} value={server} onChange={(v) => { setModel(""); setServer(v); }} />
                )}
              </Field>
            )}
            <Field label="Model">
              <InputGroup>
                <InputGroupInput aria-label="Model" list="models" placeholder="Model name" value={model} onChange={(e) => setModel(e.target.value)} />
              </InputGroup>
              <datalist id="models">{offered.map((m) => <option key={m} value={m} />)}</datalist>
            </Field>
            <Field label="Folder">
              <Button variant="outline" type="button" className="min-w-0 justify-start font-normal" onClick={() => backend.pickFolder().then((f) => f && setFolder(f))}>
                <FolderSimpleIcon /> <span className="truncate">{folder || "Choose a project folder"}</span>
              </Button>
            </Field>
          </div>
          {error && <p role="alert" className="mt-3 rounded-lg bg-red-500/10 px-3 py-2 text-[13px] select-text">{error}</p>}
          <div className="mt-4 flex justify-between">
            {onBack ? <Button variant="ghost" type="button" onClick={onBack}>Back</Button> : <span />}
            <Button type="submit" size="lg" className="key-action px-6" disabled={!ready} loading={busy}>Start</Button>
          </div>
        </form>
      </main>
    </div>
  );
}
