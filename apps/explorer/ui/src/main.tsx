import React from "react";
import { createRoot } from "react-dom/client";
import "@upow/ui/theme.css";
import "./styles.css";
import { App } from "./App";
import { registerUpowWebMcpTools } from "./webmcp";

registerUpowWebMcpTools();

const rootEl = document.getElementById("root");
if (rootEl) {
  createRoot(rootEl).render(
    <React.StrictMode>
      <App />
    </React.StrictMode>
  );
}
