// Choices made in the composer, kept for each project folder and model.
import { useState } from "react";
import type { Setup } from "./api";

export const EFFORTS: Record<string, string> = {
  none: "None",
  minimal: "Minimal",
  low: "Low",
  medium: "Medium",
  high: "High",
  xhigh: "Extra high",
  max: "Max",
};

export type Preferences = { effort: string | null; check: string };

const read = (key: string): string => localStorage.getItem(key) ?? "";

export function usePreferences(setup: Setup | null): [Preferences, (next: Preferences) => void] {
  // Which efforts work depends on the model; a check command depends on the project.
  const effortKey = `whim.effort.${setup?.provider}.${setup?.model}`;
  const checkKey = `whim.check.${setup?.folder}`;
  const [, changed] = useState(0);
  const preferences = { effort: read(effortKey) || null, check: read(checkKey) };
  const save = (next: Preferences) => {
    localStorage.setItem(effortKey, next.effort ?? "");
    localStorage.setItem(checkKey, next.check);
    changed((n) => n + 1);
  };
  return [preferences, save];
}
