import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

const bridgeTarget = process.env.VASN_BRIDGE_URL || "http://127.0.0.1:1421";

export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    proxy: {
      "/api": {
        target: bridgeTarget,
        changeOrigin: true,
      },
    },
  },
  build: {
    outDir: "dist",
    target: "es2022",
    sourcemap: false,
  },
});
