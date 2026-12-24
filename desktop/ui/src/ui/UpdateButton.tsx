import { ArrowCircleUpIcon } from "@phosphor-icons/react";
import { useState } from "react";
import { install, useUpdate } from "../updates";

export function UpdateButton({ busy }: { busy: boolean }) {
  const version = useUpdate();
  const [error, setError] = useState("");
  if (!version) return null;
  return (
    <>
      {error && <p role="alert" className="px-2 py-1 text-xs text-muted-foreground">Update failed: {error}</p>}
      <button
        className="mb-px flex h-7 w-full items-center gap-2 rounded-md px-2 text-left text-[13px] hover:bg-accent disabled:opacity-50"
        // Restarting would stop a running task.
        disabled={busy}
        title={busy ? "Available when the task finishes" : `Version ${version} is ready`}
        onClick={() => {
          setError("");
          install().catch((e) => setError(String(e)));
        }}
      >
        <span className="grid size-4 place-items-center text-brand">
          <ArrowCircleUpIcon size={16} />
        </span>
        <span className="flex-1">Restart to update</span>
      </button>
    </>
  );
}
