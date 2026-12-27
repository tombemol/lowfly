import { createRoot } from "react-dom/client";
import { createEngine } from "../engine/index.ts";
import { inTauri } from "../shared/bridge.ts";
import "../shared/theme.css";
import "./hud.css";
import { Hud } from "./Hud.tsx";
import { createMockEngine } from "./mock.ts";

if (!inTauri) {
  // Plain browser: paint a test background behind the transparent window. `?bg=light|dark`.
  const bg = new URLSearchParams(location.search).get("bg") ?? "dark";
  document.body.dataset.testBg = bg;
}

const root = document.getElementById("root");
if (root) {
  // A plain browser has no hands or eyes: the mock shows the states there.
  const engine = inTauri ? createEngine() : createMockEngine();
  Object.assign(globalThis, { lowfly: engine });
  createRoot(root).render(<Hud engine={engine} />);
}
