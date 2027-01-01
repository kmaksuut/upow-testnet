import React from "react";
import { createRoot } from "react-dom/client";
import "@upow/ui/theme.css";
import "./styles.css";
import { App } from "./App";

if (typeof navigator !== "undefined" && "modelContext" in navigator) {
  void import("./webmcp").then((m) => m.registerUpowWebMcpTools());
}

const rootEl = document.getElementById("root");
if (rootEl) {
  createRoot(rootEl).render(
    <React.StrictMode>
      <App />
    </React.StrictMode>
  );
}
