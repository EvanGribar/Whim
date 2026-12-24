import { FolderSimpleIcon, GearSixIcon, MagnifyingGlassIcon, NotePencilIcon, PlusIcon } from "@phosphor-icons/react";
import { type ReactNode } from "react";

type Row = { title: string; state?: "waiting" | "running"; active?: boolean; when?: string };

const PROJECTS: { name: string; sessions: Row[] }[] = [
  {
    name: "tally",
    sessions: [
      { title: "Fix invoice rounding", active: true, state: "waiting" },
      { title: "Add CSV export", when: "2h" },
      { title: "Explain the sync retry logic", when: "1d" },
    ],
  },
  {
    name: "harbor-api",
    sessions: [
      { title: "Rate limit the login route", state: "running" },
      { title: "Upgrade to sqlx 0.8", when: "3d" },
      { title: "Flaky websocket test", when: "5d" },
    ],
  },
];

const row = "flex h-7 w-full items-center gap-2 rounded-md px-2 text-left text-[13px] hover:bg-accent";

function Item({ icon, children, hint }: { icon: ReactNode; children: ReactNode; hint?: string }) {
  return (
    <button className={`${row} group`}>
      <span className="grid size-4 place-items-center text-muted-foreground">{icon}</span>
      <span className="flex-1">{children}</span>
      {hint && <span className="text-xs text-muted-foreground opacity-0 group-hover:opacity-100">{hint}</span>}
    </button>
  );
}

export function Sidebar({ waiting }: { waiting: boolean }) {
  return (
    <nav className="flex w-[248px] shrink-0 flex-col px-2 pb-2">
      <Item icon={<NotePencilIcon size={16} />} hint="Ctrl N">New task</Item>
      <Item icon={<MagnifyingGlassIcon size={16} />} hint="Ctrl K">Search</Item>
      <div className="mt-4 flex flex-1 flex-col gap-3 overflow-hidden">
        {PROJECTS.map((project) => (
          <section key={project.name} className="flex flex-col gap-px">
            <div className={`${row} group font-medium`}>
              <FolderSimpleIcon size={16} className="text-muted-foreground" />
              <span className="flex-1">{project.name}</span>
              <PlusIcon size={14} className="text-muted-foreground opacity-0 group-hover:opacity-100" aria-label={`New task in ${project.name}`} />
            </div>
            {project.sessions.map((s) => (
              <button key={s.title} aria-current={s.active ? "page" : undefined} className={`${row} pl-8 ${s.active ? "bg-black/[0.065] hover:bg-black/[0.065] dark:bg-white/[0.08]" : ""}`}>
                <span className="flex-1 truncate">{s.title}</span>
                {s.state === "waiting" && waiting && <span title="Waiting for your approval" className="mr-0.5 size-1.5 rounded-full bg-brand" />}
                {s.state === "running" && <span title="Running" className="mr-px size-2.5 animate-spin rounded-full border-[1.5px] border-foreground/15 border-t-foreground/60" />}
                {s.when && <span className="text-xs text-muted-foreground">{s.when}</span>}
              </button>
            ))}
          </section>
        ))}
      </div>
      <Item icon={<GearSixIcon size={16} />}>Settings</Item>
    </nav>
  );
}
