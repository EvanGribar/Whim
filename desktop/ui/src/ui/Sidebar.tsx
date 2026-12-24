import { FolderSimpleIcon, GearSixIcon, NotePencilIcon } from "@phosphor-icons/react";
import { type ReactNode } from "react";
import type { SessionEntry } from "../api";
import { UpdateButton } from "./UpdateButton";

const row = "flex h-7 w-full items-center gap-2 rounded-md px-2 text-left text-[13px] hover:bg-accent disabled:opacity-50";

function Item({ icon, children, ...props }: { icon: ReactNode; children: ReactNode; onClick: () => void; disabled?: boolean }) {
  return (
    <button className={row} {...props}>
      <span className="grid size-4 place-items-center text-muted-foreground">{icon}</span>
      <span className="flex-1">{children}</span>
    </button>
  );
}

function age(seconds: number) {
  const s = Date.now() / 1000 - seconds;
  if (s < 60) return "";
  if (s < 3600) return `${Math.floor(s / 60)}m`;
  if (s < 86400) return `${Math.floor(s / 3600)}h`;
  return `${Math.floor(s / 86400)}d`;
}

export function Sidebar({
  project,
  sessions,
  current,
  waiting,
  busy,
  onNew,
  onOpen,
  onSettings,
}: {
  project: string;
  sessions: SessionEntry[];
  current: string;
  waiting: boolean;
  busy: boolean;
  onNew: () => void;
  onOpen: (id: string) => void;
  onSettings: () => void;
}) {
  return (
    <nav className="flex w-[248px] shrink-0 flex-col px-2 pb-2">
      <Item icon={<NotePencilIcon size={16} />} onClick={onNew} disabled={busy}>New task</Item>
      <div className="mt-4 flex min-h-0 flex-1 flex-col gap-px overflow-auto">
        <div className={`${row} shrink-0 font-medium hover:bg-transparent`}>
          <FolderSimpleIcon size={16} className="text-muted-foreground" />
          <span className="truncate">{project}</span>
        </div>
        {sessions.map((s) => {
          const active = s.id === current;
          return (
            <button
              key={s.id}
              aria-current={active ? "page" : undefined}
              disabled={busy && !active}
              onClick={() => !active && onOpen(s.id)}
              className={`${row} shrink-0 pl-8 ${active ? "bg-black/[0.065] hover:bg-black/[0.065] dark:bg-white/[0.08]" : ""}`}
            >
              <span className="flex-1 truncate">{s.title}</span>
              {active && waiting && <span title="Waiting for your approval" className="mr-0.5 size-1.5 rounded-full bg-brand" />}
              {active && busy && !waiting && <span title="Running" className="mr-px size-2.5 animate-spin rounded-full border-[1.5px] border-foreground/15 border-t-foreground/60" />}
              {!active && <span className="text-xs text-muted-foreground">{age(s.modified)}</span>}
            </button>
          );
        })}
      </div>
      <UpdateButton busy={busy} />
      <Item icon={<GearSixIcon size={16} />} onClick={onSettings} disabled={busy}>Settings</Item>
    </nav>
  );
}
