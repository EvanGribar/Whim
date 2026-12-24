import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { TooltipProvider } from "@/registry/default/ui/tooltip";
import "./app.css";
import { Setup } from "./screens/Setup";
import { Task } from "./screens/Task";

const params = new URLSearchParams(location.search);
document.documentElement.classList.toggle("dark", params.get("theme") === "dark");

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <TooltipProvider delay={300}>{params.get("screen") === "setup" ? <Setup /> : <Task />}</TooltipProvider>
  </StrictMode>,
);
