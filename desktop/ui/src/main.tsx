import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { TooltipProvider } from "@/registry/default/ui/tooltip";
import { App } from "./App";
import "./app.css";

// `?theme=dark` is for previews; the app follows Windows.
const theme = new URLSearchParams(location.search).get("theme");
const dark = matchMedia("(prefers-color-scheme: dark)");
const apply = () => document.documentElement.classList.toggle("dark", theme ? theme === "dark" : dark.matches);
dark.addEventListener("change", apply);
apply();

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <TooltipProvider delay={300}>
      <App />
    </TooltipProvider>
  </StrictMode>,
);
