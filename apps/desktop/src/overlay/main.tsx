// Full-monitor, click-through layer. Everything here is a pre-rendered element that only
// changes transform and opacity, written straight to the DOM: no React re-render per event.
import { createRoot } from "react-dom/client";
import { useEffect, useRef } from "react";
import { inTauri, on, shell } from "../shared/bridge.ts";
import type { OverlayEvent, Phase } from "../shared/types.ts";
import "../shared/theme.css";
import "./overlay.css";

const RING_PAD = 5;
const CORNER = 12;
const STROKE = 2.5;
const RING_IDLE_MS = 5000;

function Overlay() {
  const rootRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const root = rootRef.current;
    if (!root) return;
    const pick = <T extends HTMLElement>(name: string) => root.querySelector<T>(`[data-part="${name}"]`);
    const ring = pick("ring");
    const chip = pick("chip");
    const chipText = pick("chip-text");
    const ripples = pick("ripples");
    const note = pick("note");
    const noteText = pick("note-text");
    const noteTip = pick("note-tip");
    const noteDot = pick("note-dot");
    const pieces = ring ? (Array.from(ring.children) as HTMLElement[]) : [];
    if (!ring || !chip || !chipText || !ripples || !note || !noteText || !noteTip || !noteDot) return;

    let glow = true;
    let ringShown = false;
    let guidePinned = false;
    let guideId: string | undefined;
    let ringTimer: ReturnType<typeof setTimeout> | undefined;
    let noteTimer: ReturnType<typeof setTimeout> | undefined;

    const place = (index: number, x: number, y: number, sx = 1, sy = 1) => {
      const piece = pieces[index];
      if (piece) piece.style.transform = `translate3d(${x}px, ${y}px, 0) scale(${sx}, ${sy})`;
    };

    const hideRing = () => {
      clearTimeout(ringTimer);
      if (guidePinned) return;
      ringShown = false;
      ring.dataset.on = "false";
      chip.dataset.on = "false";
    };
    const hideNote = () => {
      clearTimeout(noteTimer);
      if (guidePinned) return;
      note.dataset.on = "false";
    };

    const dismissGuide = (id?: string) => {
      if (!guidePinned || (id && guideId && id !== guideId)) return;
      guidePinned = false;
      guideId = undefined;
      ring.dataset.persist = "false";
      chip.dataset.persist = "false";
      note.dataset.persist = "false";
      hideRing();
      hideNote();
    };

    const showTarget = (event: Extract<OverlayEvent, { kind: "target" }>) => {
      const x = Math.round(event.x - RING_PAD);
      const y = Math.round(event.y - RING_PAD);
      const w = Math.max(CORNER * 2, Math.round(event.width + RING_PAD * 2));
      const h = Math.max(CORNER * 2, Math.round(event.height + RING_PAD * 2));
      // First appearance: land without sliding in from the corner of the screen.
      ring.dataset.jump = ringShown ? "false" : "true";
      place(0, x, y);
      place(1, x + w - CORNER, y);
      place(2, x, y + h - CORNER);
      place(3, x + w - CORNER, y + h - CORNER);
      place(4, x + CORNER, y, w - CORNER * 2, 1);
      place(5, x + CORNER, y + h - STROKE, w - CORNER * 2, 1);
      place(6, x, y + CORNER, 1, h - CORNER * 2);
      place(7, x + w - STROKE, y + CORNER, 1, h - CORNER * 2);

      chipText.textContent = event.label;
      if (event.persist) {
        guidePinned = true;
        guideId = event.id;
      }
      ring.dataset.persist = event.persist || guidePinned ? "true" : "false";
      chip.dataset.persist = event.persist || guidePinned ? "true" : "false";
      chip.dataset.jump = ring.dataset.jump;
      const above = y - 30 >= 6;
      const chipX = Math.max(6, Math.min(x, window.innerWidth - chip.offsetWidth - 6));
      chip.style.transform = `translate3d(${chipX}px, ${above ? y - 30 : y + h + 6}px, 0)`;
      chip.dataset.on = event.label ? "true" : "false";

      void ring.offsetWidth; // commit the jump before the transition is switched back on
      ring.dataset.on = "true";
      ringShown = true;
      clearTimeout(ringTimer);
      if (!event.persist && !guidePinned) ringTimer = setTimeout(hideRing, RING_IDLE_MS);
    };

    const showClick = (x: number, y: number, still = false) => {
      const ripple = document.createElement("i");
      ripple.className = "ripple";
      ripple.style.left = `${x}px`;
      ripple.style.top = `${y}px`;
      if (still) {
        // Screenshots only: hold the ripple halfway and leave the ring alone.
        ripple.style.animationDelay = "-120ms";
        ripple.style.animationPlayState = "paused";
        ripples.append(ripple);
        return;
      }
      ripple.addEventListener("animationend", () => ripple.remove(), { once: true });
      ripples.append(ripple);
      while (ripples.childElementCount > 4) ripples.firstElementChild?.remove();
      // The ring did its job: let it go shortly after the click.
      if (!guidePinned) {
        clearTimeout(ringTimer);
        ringTimer = setTimeout(hideRing, 650);
      }
    };

    const showNote = (x: number, y: number, text: string, persist = false, id?: string) => {
      if (guidePinned && !persist) return;
      noteText.textContent = text;
      if (persist) {
        guidePinned = true;
        guideId = id;
      }
      note.dataset.persist = persist ? "true" : "false";
      const width = note.offsetWidth;
      const height = note.offsetHeight;
      const below = y + 18 + height < window.innerHeight - 8;
      const left = Math.max(8, Math.min(x - width / 2, window.innerWidth - width - 8));
      const top = below ? y + 18 : y - 18 - height;
      note.style.transform = `translate3d(${Math.round(left)}px, ${Math.round(top)}px, 0)`;
      note.dataset.side = below ? "below" : "above";
      noteTip.style.transform = `translate3d(${Math.round(Math.max(12, Math.min(x - left, width - 12)))}px, 0, 0) rotate(45deg)`;
      noteDot.style.transform = `translate3d(${Math.round(x - 4)}px, ${Math.round(y - 4)}px, 0)`;
      note.dataset.on = "true";
      clearTimeout(noteTimer);
      if (!persist && !guidePinned) noteTimer = setTimeout(hideNote, 10000);
    };

    const clearAll = () => {
      guidePinned = false;
      guideId = undefined;
      hideRing();
      hideNote();
      ring.dataset.persist = "false";
      chip.dataset.persist = "false";
      note.dataset.persist = "false";
      ripples.replaceChildren();
    };

    const setPhase = (phase: Phase) => {
      root.dataset.phase = glow ? phase : "off";
      root.dataset.realPhase = phase;
      if (phase === "off") clearAll();
    };

    const handle = (event: OverlayEvent) => {
      switch (event.kind) {
        case "target":
          return showTarget(event);
        case "click":
          return showClick(event.x, event.y);
        case "note":
          return showNote(event.x, event.y, event.text, event.persist, event.id);
        case "dismiss":
          return dismissGuide(event.id);
        case "phase":
          return setPhase(event.phase);
        case "clear":
          return clearAll();
      }
    };

    const unlisten = [on("overlay", handle)];
    if (inTauri) {
      const applyGlow = (value: boolean) => {
        glow = value;
        setPhase((root.dataset.realPhase as Phase | undefined) ?? "off");
      };
      shell.configGet().then((config) => applyGlow(config.glow), () => {});
      unlisten.push(on("config-changed", (config) => applyGlow(config.glow)));
    } else {
      // Plain browser: `?phase=acting&demo=1` draws one of everything for a screenshot.
      const params = new URLSearchParams(location.search);
      document.body.dataset.testBg = params.get("bg") ?? "dark";
      handle({ kind: "phase", phase: (params.get("phase") as Phase | null) ?? "acting" });
      if (params.has("demo")) {
        handle({ kind: "target", x: 300, y: 220, width: 132, height: 36, label: "Biblioteca" });
        showClick(620, 300, true);
        handle({ kind: "note", x: 760, y: 420, text: "É aqui que você troca a senha" });
      }
    }

    return () => {
      clearTimeout(ringTimer);
      clearTimeout(noteTimer);
      for (const stop of unlisten) void stop.then((off) => off());
    };
  }, []);

  return (
    <div className="overlay" ref={rootRef} data-phase="off" aria-hidden="true">
      <div className="edge edge-top" />
      <div className="edge edge-right" />
      <div className="edge edge-bottom" />
      <div className="edge edge-left" />
      <div className="ring" data-part="ring" data-on="false">
        <i className="corner tl" />
        <i className="corner tr" />
        <i className="corner bl" />
        <i className="corner br" />
        <i className="side side-h" />
        <i className="side side-h" />
        <i className="side side-v" />
        <i className="side side-v" />
      </div>
      <div className="chip" data-part="chip" data-on="false">
        <span className="chip-mark" />
        <span data-part="chip-text" />
      </div>
      <div data-part="ripples" />
      <div className="note" data-part="note" data-on="false">
        <i className="note-tip" data-part="note-tip" />
        <span data-part="note-text" />
      </div>
      <i className="note-dot" data-part="note-dot" />
    </div>
  );
}

const root = document.getElementById("root");
if (root) createRoot(root).render(<Overlay />);
