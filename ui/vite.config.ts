import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Tauri serves the dev build from this fixed port (see src-tauri/tauri.conf.json).
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: "127.0.0.1",
  },
  build: {
    target: "es2022",
    outDir: "dist",
    emptyOutDir: true,
    // One bundle for a desktop app is fine; MUI alone is ~400 kB.
    chunkSizeWarningLimit: 1200,
  },
});
