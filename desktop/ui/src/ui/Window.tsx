import { type ReactNode } from "react";
import { windowControls } from "../api";
import { Mark } from "./Mark";

// Windows 11 caption buttons, drawn to the Fluent metrics (46px wide, 10px glyphs).
function Caption() {
  return (
    <div className="flex h-10 text-foreground/80">
      {([
        ["Minimize", "M0 5.5h10", windowControls.minimize],
        ["Maximize", "M2 .5h6A1.5 1.5 0 0 1 9.5 2v6A1.5 1.5 0 0 1 8 9.500H2A1.5 1.5 0 0 1 .5 8V2A1.5 1.5 0 0 1 2 .5Z", windowControls.maximize],
        ["Close", "M.5.5l9 9M9.500.5l-9 9", windowControls.close],
      ] as const).map(([label, d, act]) => (
        <button key={label} onClick={act} aria-label={label} className={`grid w-[46px] place-items-center ${label === "Close" ? "hover:bg-[#c42b1c] hover:text-white" : "hover:bg-accent"}`}>
          <svg width="10" height="10" viewBox="0 0 10 10" fill="none" stroke="currentColor"><path d={d} /></svg>
        </button>
      ))}
    </div>
  );
}

export function TitleBar({ children }: { children?: ReactNode }) {
  return (
    <header data-tauri-drag-region className="flex h-10 shrink-0 items-center justify-between">
      <div data-tauri-drag-region className="flex items-center gap-3 pl-4">
        <Mark />
        {children}
      </div>
      <Caption />
    </header>
  );
}
