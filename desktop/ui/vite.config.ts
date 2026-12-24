import { fileURLToPath } from "node:url";
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

export default defineConfig({
  // Relative paths, so the desktop shells can load the build from disk.
  base: "./",
  plugins: [react(), tailwindcss()],
  resolve: {
    alias: { "@/registry/default": fileURLToPath(new URL("./src/coss", import.meta.url)) },
  },
});
