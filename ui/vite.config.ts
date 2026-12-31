import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

// Tauri serves the built files. The dev server port matches tauri.conf.json devUrl.
export default defineConfig({
  plugins: [react(), tailwindcss()],
  clearScreen: false,
  server: { port: 1420, strictPort: true },
  // One local bundle loaded from disk by the app, so the web chunk-size warning does not apply.
  build: { target: "es2022", chunkSizeWarningLimit: 1500 },
  test: {
    environment: "jsdom",
    setupFiles: ["./tests/setup.ts"],
    include: ["tests/**/*.test.{ts,tsx}"],
    // The logo test reads the built CSS as text (`?raw`), so built CSS is not emptied.
    css: { include: [/dist\/assets\/.*\.css/] },
  },
});
