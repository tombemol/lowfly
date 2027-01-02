import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "../shared/theme.css";
import "./settings.css";
import { App } from "./App.tsx";
import { UpdatePromptHost } from "./UpdatePromptHost.tsx";
import { load } from "./store.ts";

void load();
createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
    <UpdatePromptHost />
  </StrictMode>,
);
