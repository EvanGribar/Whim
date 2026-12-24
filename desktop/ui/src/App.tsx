import { useCallback, useEffect, useReducer, useState } from "react";
import { backend, type Choice, type Mode, type Opened, type SessionEntry, type Setup } from "./api";
import { SetupScreen } from "./screens/Setup";
import { Task } from "./screens/Task";
import { empty, reduce } from "./session";

export function App() {
  const [setup, setSetup] = useState<Setup | null>(null);
  const [screen, setScreen] = useState<"loading" | "setup" | "task">("loading");
  const [session, dispatch] = useReducer(reduce, empty);
  const [sessions, setSessions] = useState<SessionEntry[]>([]);
  const [current, setCurrent] = useState("");
  const [mode, setMode] = useState<Mode>("ask");

  const fail = useCallback((error: unknown) => dispatch({ type: "error", message: String(error) }), []);
  const refresh = useCallback(() => backend.listSessions().then(setSessions, fail), [fail]);
  const show = useCallback(
    (opened: Opened) => {
      setCurrent(opened.session_id);
      // The demo sends its events after this, so nothing is lost by resetting.
      dispatch({ type: "opened", history: opened.history });
      setScreen("task");
      refresh();
    },
    [refresh],
  );

  useEffect(() => {
    let stop = () => {};
    let gone = false;
    backend
      .subscribe((event) => {
        dispatch(event);
        // The title of a new session exists once its first task is logged.
        if (event.type === "done" || (event.type === "tool_start")) refresh();
      })
      .then(async (unlisten) => {
        if (gone) return unlisten();
        stop = unlisten;
        const saved = await backend.getSetup();
        if (!saved) return setScreen("setup");
        setSetup(saved);
        try {
          show(await backend.openSession("ask", null));
        } catch (error) {
          setScreen("setup");
          fail(error);
        }
      });
    return () => {
      gone = true;
      stop();
    };
  }, [fail, refresh, show]);

  if (screen === "loading") return null;
  if (screen === "setup" || !setup) {
    return (
      <SetupScreen
        saved={setup}
        onBack={current ? () => setScreen("task") : undefined}
        onDone={(chosen, opened) => {
          setSetup(chosen);
          setMode("ask");
          show(opened);
        }}
      />
    );
  }

  const open = (id: string | null, as: Mode = mode) => backend.openSession(as, id).then(show, fail);
  return (
    <Task
      setup={setup}
      session={session}
      sessions={sessions}
      current={current}
      mode={mode}
      onMode={(next) => {
        setMode(next);
        // Permissions belong to the agent, so reopen this session with them.
        // A session with nothing said yet has no transcript to resume.
        open(session.items.length ? current : null, next);
      }}
      onSend={(text) => {
        if (session.approval) {
          const { id } = session.approval;
          dispatch({ type: "answered" });
          backend.answer(id, "deny", text).catch(fail);
        } else {
          backend.send(text).catch(fail);
        }
      }}
      onAnswer={(choice: Choice) => {
        if (!session.approval) return;
        const { id } = session.approval;
        dispatch({ type: "answered" });
        backend.answer(id, choice, null).catch(fail);
      }}
      onStop={() => backend.cancel().catch(fail)}
      onUndo={() => backend.undo().catch(fail)}
      onNew={() => open(null)}
      onOpen={(id) => open(id)}
      onSettings={() => setScreen("setup")}
    />
  );
}
