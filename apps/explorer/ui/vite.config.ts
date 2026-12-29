import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import path from "node:path";

export default defineConfig({
  plugins: [react()],
  resolve: {
    dedupe: ["react", "react-dom"],
    alias: {
      "@upow/network-model": path.resolve(__dirname, "../../../packages/network-model/src/index.ts"),
      "@upow/ui/theme.css": path.resolve(__dirname, "../../../packages/ui/src/theme.css"),
      "@upow/ui": path.resolve(__dirname, "../../../packages/ui/src/index.ts"),
    },
  },
  build: {
    outDir: "../dist",
    emptyOutDir: true,
    sourcemap: false,
    target: "es2022",
    cssCodeSplit: true,
    rollupOptions: {
      output: {
        manualChunks(id) {
          if (id.includes("node_modules/react-dom") || id.includes("node_modules/react/")) {
            return "react-vendor";
          }
          if (id.includes("lucide-react")) {
            return "icons-vendor";
          }
          return undefined;
        },
      },
    },
  },
});
