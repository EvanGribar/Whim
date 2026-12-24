// New versions of the app. The Rust side downloads and verifies them; the screen
// only says one is ready. In a browser, `?update` shows that state.
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { inApp } from "./api";

const EVERY = 6 * 60 * 60 * 1000;

const check = (): Promise<string | null> =>
  inApp ? invoke("check_update") : Promise.resolve(new URLSearchParams(location.search).has("update") ? "0.3.0" : null);

export const install = (): Promise<void> => (inApp ? invoke("install_update") : Promise.resolve());

/** The version waiting to be installed, if there is one. */
export function useUpdate() {
  const [version, setVersion] = useState<string | null>(null);
  useEffect(() => {
    // Being offline is normal, so a failed check is only logged and tried again.
    const look = () => check().then((found) => found && setVersion(found), console.warn);
    look();
    const timer = setInterval(look, EVERY);
    return () => clearInterval(timer);
  }, []);
  return version;
}
