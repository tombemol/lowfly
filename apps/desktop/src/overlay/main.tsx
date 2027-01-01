// Full-monitor, click-through spatial overlay canvas.
// All dynamic elements are mutated directly in the DOM with batched rAF reads/writes:
// zero React re-renders per event and zero layout thrashing inside event handlers.
import { createRoot } from "react-dom/client";
import { useEffect, useRef } from "react";
import { inTauri, on, shell } from "../shared/bridge.ts";
import type { OverlayEvent, Phase, ScreenItem } from "../shared/types.ts";
import "../shared/theme.css";
import "./overlay.css";

const MAX_PINS = 8;
const DEFAULT_PIN_ID = "default";
const RING_PAD = 5;
const CORNER = 12;
const STROKE = 2.5;
const EDGE_MARGIN = 10;
const TARGET_IDLE_MS = 1400;
const TARGET_AFTER_CLICK_MS = 650;
const NOTE_IDLE_MS = 10000;
const EXIT_MS = 220;
const MAX_RIPPLES = 4;
const MAX_SCROLLS = 3;
const CLICK_CLEANUP_MS = 680;
const SCROLL_CLEANUP_MS = 900;
const DRAG_IDLE_MS = 1400;
const SOM_MARGIN = 14;
const SVG_NS = "http://www.w3.org/2000/svg";

const VALID_PHASES: ReadonlySet<string> = new Set<Phase>([
  "off",
  "connecting",
  "listening",
  "thinking",
  "speaking",
  "acting",
  "yielding",
  "confirming",
  "error",
]);

function isPhase(value: string | null): value is Phase {
  return value !== null && VALID_PHASES.has(value);
}

function clamp(value: number, min: number, max: number): number {
  if (max < min) return min;
  return Math.max(min, Math.min(value, max));
}

function normalizeStep(step: number | undefined): number | null {
  if (typeof step !== "number" || !Number.isFinite(step)) return null;
  const rounded = Math.round(step);
  if (rounded < 1 || rounded > MAX_PINS) return null;
  return rounded;
}

function clipBoxEdge(
  cx: number,
  cy: number,
  halfW: number,
  halfH: number,
  dirX: number,
  dirY: number,
): [number, number] {
  const tx = Math.abs(dirX) > 1e-4 ? halfW / Math.abs(dirX) : Number.POSITIVE_INFINITY;
  const ty = Math.abs(dirY) > 1e-4 ? halfH / Math.abs(dirY) : Number.POSITIVE_INFINITY;
  const dist = Math.min(tx, ty);
  return [cx + dirX * dist, cy + dirY * dist];
}

function makeEl<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className: string,
): HTMLElementTagNameMap[K] {
  const el = document.createElement(tag);
  el.className = className;
  return el;
}

function makeSvg<K extends keyof SVGElementTagNameMap>(
  tag: K,
  className?: string,
): SVGElementTagNameMap[K] {
  const el = document.createElementNS(SVG_NS, tag);
  if (className) el.setAttribute("class", className);
  return el;
}

function useMountEffect(effect: () => void | (() => void)) {
  useEffect(effect, []);
}

interface TargetData {
  x: number;
  y: number;
  width: number;
  height: number;
  label: string;
}

interface NoteData {
  x: number;
  y: number;
  text: string;
}

interface PinElements {
  layer: HTMLDivElement;
  ring: HTMLDivElement;
  pieces: HTMLElement[];
  chip: HTMLDivElement;
  chipText: HTMLSpanElement;
  stepBadge: HTMLSpanElement;
  note: HTMLDivElement;
  noteText: HTMLSpanElement;
  noteTip: HTMLElement;
  noteDot: HTMLElement;
}

interface Pin {
  id: string;
  target: TargetData | null;
  note: NoteData | null;
  persist: boolean;
  step: number | null;
  order: number;
  shown: boolean;
  targetTimer: ReturnType<typeof setTimeout> | undefined;
  noteTimer: ReturnType<typeof setTimeout> | undefined;
  el: PinElements;
}

interface DragState {
  fromX: number;
  fromY: number;
  toX: number;
  toY: number;
  active: boolean;
  still: boolean;
}

interface TypeState {
  x: number;
  y: number;
  length: number;
  active: boolean;
}

interface ScrollEntry {
  el: HTMLDivElement;
  x: number;
  y: number;
  still: boolean;
}

function createPinElements(id: string): PinElements {
  const layer = makeEl("div", "pin-layer");
  layer.dataset.pinId = id;

  const ring = makeEl("div", "ring");
  ring.dataset.on = "false";
  ring.dataset.jump = "true";
  const pieceClasses = [
    "corner tl",
    "corner tr",
    "corner bl",
    "corner br",
    "side side-h",
    "side side-h",
    "side side-v",
    "side side-v",
  ];
  const pieces = pieceClasses.map((cls) => {
    const piece = makeEl("i", cls);
    ring.append(piece);
    return piece;
  });

  const chip = makeEl("div", "chip");
  chip.dataset.on = "false";
  chip.dataset.jump = "true";
  const chipMark = makeEl("span", "chip-mark");
  const chipText = makeEl("span", "chip-text");
  chip.append(chipMark, chipText);

  const stepBadge = makeEl("span", "step-badge");
  stepBadge.dataset.on = "false";

  const note = makeEl("div", "note");
  note.dataset.on = "false";
  const noteTip = makeEl("i", "note-tip");
  const noteText = makeEl("span", "note-text");
  note.append(noteTip, noteText);

  const noteDot = makeEl("i", "note-dot");
  noteDot.dataset.on = "false";

  layer.append(ring, chip, note, noteDot, stepBadge);
  return { layer, ring, pieces, chip, chipText, stepBadge, note, noteText, noteTip, noteDot };
}

function createScrollIcon(): SVGSVGElement {
  const svg = makeSvg("svg", "scroll-svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("width", "24");
  svg.setAttribute("height", "24");
  const first = makeSvg("path", "scroll-chevron first");
  first.setAttribute("d", "M6 9l6 6 6-6");
  const second = makeSvg("path", "scroll-chevron second");
  second.setAttribute("d", "M6 3l6 6 6-6");
  svg.append(second, first);
  return svg;
}

function nearRect(t: TargetData, x: number, y: number, pad: number): boolean {
  return (
    x >= t.x - pad &&
    x <= t.x + t.width + pad &&
    y >= t.y - pad &&
    y <= t.y + t.height + pad
  );
}

function Overlay() {
  const rootRef = useRef<HTMLDivElement>(null);

  useMountEffect(() => {
    const root = rootRef.current;
    if (!root) return;

    const pick = <T extends Element>(name: string) =>
      root.querySelector<T>(`[data-part="${name}"]`);

    const pinsLayer = pick<HTMLDivElement>("pins");
    const connectorsSvg = pick<SVGSVGElement>("connectors-svg");
    const connectorsGroup = pick<SVGGElement>("connectors");
    const dragSvg = pick<SVGSVGElement>("drag-svg");
    const dragCasing = pick<SVGPathElement>("drag-casing");
    const dragPath = pick<SVGPathElement>("drag-path");
    const dragOriginHalo = pick<SVGCircleElement>("drag-origin-halo");
    const dragOrigin = pick<SVGCircleElement>("drag-origin");
    const dragDest = pick<SVGCircleElement>("drag-dest");
    const ripplesLayer = pick<HTMLDivElement>("ripples");
    const scrollsLayer = pick<HTMLDivElement>("scrolls");
    const typeBadge = pick<HTMLDivElement>("type-badge");
    const typeFill = pick<HTMLDivElement>("type-fill");
    const typeCount = pick<HTMLSpanElement>("type-count");
    const somLayer = pick<HTMLDivElement>("som");

    if (
      !pinsLayer ||
      !connectorsSvg ||
      !connectorsGroup ||
      !dragSvg ||
      !dragCasing ||
      !dragPath ||
      !dragOriginHalo ||
      !dragOrigin ||
      !dragDest ||
      !ripplesLayer ||
      !scrollsLayer ||
      !typeBadge ||
      !typeFill ||
      !typeCount ||
      !somLayer
    ) {
      return;
    }

    let glow = true;
    let nextOrder = 1;
    let layoutRaf = 0;
    let unfreezeRaf = 0;
    let lastSvgW = 0;
    let lastSvgH = 0;
    let dragTimer: ReturnType<typeof setTimeout> | undefined;
    let typeTimer: ReturnType<typeof setTimeout> | undefined;
    let disposed = false;

    const pins = new Map<string, Pin>();
    const pendingUnfreeze = new Set<Pin>();
    const cleanupTimers = new Set<ReturnType<typeof setTimeout>>();
    const activeScrolls = new Set<ScrollEntry>();

    let dragState: DragState = {
      fromX: 0,
      fromY: 0,
      toX: 0,
      toY: 0,
      active: false,
      still: false,
    };
    let typeState: TypeState = { x: 0, y: 0, length: 0, active: false };
    let somItems: ScreenItem[] = [];
    let somActive = false;
    let somNodes: HTMLSpanElement[] = [];

    const trackTimeout = (fn: () => void, ms: number): ReturnType<typeof setTimeout> => {
      const id = setTimeout(() => {
        cleanupTimers.delete(id);
        if (!disposed) fn();
      }, ms);
      cleanupTimers.add(id);
      return id;
    };

    const syncGuideAttr = () => {
      let hasGuide = false;
      for (const pin of pins.values()) {
        if (pin.persist || pin.step !== null) {
          hasGuide = true;
          break;
        }
      }
      root.dataset.guide = hasGuide ? "true" : "false";
    };

    const syncSvgViewport = (vw: number, vh: number) => {
      if (vw === lastSvgW && vh === lastSvgH) return;
      lastSvgW = vw;
      lastSvgH = vh;
      const box = `0 0 ${vw} ${vh}`;
      connectorsSvg.setAttribute("viewBox", box);
      dragSvg.setAttribute("viewBox", box);
    };

    const scheduleUnfreeze = () => {
      if (unfreezeRaf || pendingUnfreeze.size === 0) return;
      unfreezeRaf = requestAnimationFrame(() => {
        unfreezeRaf = 0;
        for (const pin of pendingUnfreeze) {
          pin.el.ring.dataset.jump = "false";
          pin.el.chip.dataset.jump = "false";
        }
        pendingUnfreeze.clear();
      });
    };

    const flushLayout = () => {
      layoutRaf = 0;
      const vw = window.innerWidth;
      const vh = window.innerHeight;
      if (vw <= 0 || vh <= 0) return;
      syncSvgViewport(vw, vh);

      // ---- Single batched READ phase ----
      const pinMeasurements = new Map<
        string,
        { chipW: number; chipH: number; noteW: number; noteH: number }
      >();
      for (const pin of pins.values()) {
        const chipW = pin.target && pin.target.label ? pin.el.chip.offsetWidth : 0;
        const chipH = pin.target && pin.target.label ? pin.el.chip.offsetHeight : 0;
        const noteW = pin.note ? pin.el.note.offsetWidth : 0;
        const noteH = pin.note ? pin.el.note.offsetHeight : 0;
        pinMeasurements.set(pin.id, { chipW, chipH, noteW, noteH });
      }
      const typeW = typeState.active ? typeBadge.offsetWidth : 0;
      const typeH = typeState.active ? typeBadge.offsetHeight : 0;

      // ---- Single batched WRITE phase ----
      const steppedPins: Array<{ pin: Pin; cx: number; cy: number; hw: number; hh: number }> = [];

      for (const pin of pins.values()) {
        const isGuide = pin.persist || pin.step !== null;
        const m = pinMeasurements.get(pin.id);
        const guideVal = isGuide ? "true" : "false";
        const persistVal = pin.persist ? "true" : "false";
        pin.el.layer.dataset.guide = guideVal;
        pin.el.layer.dataset.persist = persistVal;

        let targetBox: { x: number; y: number; w: number; h: number } | null = null;
        let anchorCx = 0;
        let anchorCy = 0;
        let anchorHw = 10;
        let anchorHh = 10;

        if (pin.target) {
          const x = Math.round(pin.target.x - RING_PAD);
          const y = Math.round(pin.target.y - RING_PAD);
          const w = Math.max(CORNER * 2, Math.round(pin.target.width + RING_PAD * 2));
          const h = Math.max(CORNER * 2, Math.round(pin.target.height + RING_PAD * 2));
          targetBox = { x, y, w, h };
          anchorCx = x + w / 2;
          anchorCy = y + h / 2;
          anchorHw = w / 2 + 4;
          anchorHh = h / 2 + 4;

          if (!pin.shown) {
            pin.el.ring.dataset.jump = "true";
            pin.el.chip.dataset.jump = "true";
          }

          const place = (index: number, px: number, py: number, sx = 1, sy = 1) => {
            const piece = pin.el.pieces[index];
            if (piece) piece.style.transform = `translate3d(${px}px, ${py}px, 0) scale(${sx}, ${sy})`;
          };
          place(0, x, y);
          place(1, x + w - CORNER, y);
          place(2, x, y + h - CORNER);
          place(3, x + w - CORNER, y + h - CORNER);
          place(4, x + CORNER, y, w - CORNER * 2, 1);
          place(5, x + CORNER, y + h - STROKE, w - CORNER * 2, 1);
          place(6, x, y + CORNER, 1, h - CORNER * 2);
          place(7, x + w - STROKE, y + CORNER, 1, h - CORNER * 2);

          pin.el.ring.dataset.guide = guideVal;
          pin.el.ring.dataset.on = "true";

          if (pin.target.label && m) {
            const chipW = Math.max(1, m.chipW);
            const chipH = Math.max(24, m.chipH);
            const above = y - chipH - 6 >= EDGE_MARGIN;
            const rawChipX = above && pin.step !== null ? x + 18 : x;
            const chipX = clamp(rawChipX, EDGE_MARGIN, vw - chipW - EDGE_MARGIN);
            const chipY = clamp(
              above ? y - chipH - 6 : y + h + 6,
              EDGE_MARGIN,
              vh - chipH - EDGE_MARGIN,
            );
            pin.el.chip.style.transform = `translate3d(${Math.round(chipX)}px, ${Math.round(chipY)}px, 0)`;
            pin.el.chip.dataset.guide = guideVal;
            pin.el.chip.dataset.on = "true";
          } else {
            pin.el.chip.dataset.on = "false";
          }

          if (!pin.shown) {
            pin.shown = true;
            pendingUnfreeze.add(pin);
          }
        } else {
          pin.el.ring.dataset.on = "false";
          pin.el.chip.dataset.on = "false";
        }

        if (pin.note && m) {
          const noteW = Math.max(1, m.noteW);
          const noteH = Math.max(1, m.noteH);
          const baseBottom = targetBox ? targetBox.y + targetBox.h : pin.note.y;
          const baseTop = targetBox ? targetBox.y : pin.note.y;
          const anchorX = pin.note.x;
          const anchorY = pin.note.y;

          const belowTop = baseBottom + 14;
          const aboveTop = baseTop - 14 - noteH;
          let below = belowTop + noteH <= vh - EDGE_MARGIN;
          if (!below && aboveTop < EDGE_MARGIN) {
            below = vh - belowTop >= baseTop;
          }
          const rawTop = below ? belowTop : aboveTop;
          const top = clamp(rawTop, EDGE_MARGIN, vh - noteH - EDGE_MARGIN);
          const left = clamp(anchorX - noteW / 2, EDGE_MARGIN, vw - noteW - EDGE_MARGIN);
          const tipX = clamp(anchorX - left, 14, Math.max(14, noteW - 14));

          pin.el.note.dataset.guide = guideVal;
          pin.el.note.dataset.persist = persistVal;
          pin.el.note.dataset.side = below ? "below" : "above";
          pin.el.note.style.transform = `translate3d(${Math.round(left)}px, ${Math.round(top)}px, 0)`;
          pin.el.noteTip.style.transform = `translate3d(${Math.round(tipX)}px, 0, 0) rotate(45deg)`;
          pin.el.note.dataset.on = "true";

          // Hide anchor dot when overlapping the target ring edge cleanly.
          if (targetBox) {
            pin.el.noteDot.dataset.on = "false";
          } else {
            anchorCx = anchorX;
            anchorCy = anchorY;
            anchorHw = 12;
            anchorHh = 12;
            pin.el.noteDot.dataset.guide = guideVal;
            pin.el.noteDot.style.transform = `translate3d(${Math.round(anchorX - 4)}px, ${Math.round(anchorY - 4)}px, 0)`;
            pin.el.noteDot.dataset.on = "true";
          }
        } else {
          pin.el.note.dataset.on = "false";
          pin.el.noteDot.dataset.on = "false";
        }

        if (pin.step !== null && (targetBox || pin.note)) {
          const badgeX = targetBox
            ? clamp(targetBox.x - 10, EDGE_MARGIN, vw - 26)
            : clamp(anchorCx - 26, EDGE_MARGIN, vw - 26);
          const badgeY = targetBox
            ? clamp(targetBox.y - 10, EDGE_MARGIN, vh - 26)
            : clamp(anchorCy - 10, EDGE_MARGIN, vh - 26);
          pin.el.stepBadge.textContent = String(pin.step);
          pin.el.stepBadge.style.transform = `translate3d(${Math.round(badgeX)}px, ${Math.round(badgeY)}px, 0)`;
          pin.el.stepBadge.dataset.on = "true";
          steppedPins.push({ pin, cx: anchorCx, cy: anchorCy, hw: anchorHw, hh: anchorHh });
        } else {
          pin.el.stepBadge.dataset.on = "false";
        }
      }

      // Render smooth SVG quadratic Bézier connector arrows linking consecutive step pins (1→2→3).
      steppedPins.sort((a, b) => (a.pin.step ?? 0) - (b.pin.step ?? 0));
      if (steppedPins.length >= 2) {
        const frag = document.createDocumentFragment();
        for (let i = 0; i < steppedPins.length - 1; i++) {
          const a = steppedPins[i];
          const b = steppedPins[i + 1];
          if (!a || !b) continue;
          const dx = b.cx - a.cx;
          const dy = b.cy - a.cy;
          const dist = Math.hypot(dx, dy);
          if (dist < 18) continue;
          const ux = dx / dist;
          const uy = dy / dist;
          const [sx, sy] = clipBoxEdge(a.cx, a.cy, a.hw, a.hh, ux, uy);
          const [ex, ey] = clipBoxEdge(b.cx, b.cy, b.hw + 4, b.hh + 4, -ux, -uy);
          const segLen = Math.hypot(ex - sx, ey - sy);
          if (segLen < 12) continue;
          let nx = -(ey - sy) / segLen;
          let ny = (ex - sx) / segLen;
          if (ny > 0.2) {
            nx = -nx;
            ny = -ny;
          }
          const bend = Math.min(54, Math.max(16, segLen * 0.16));
          const cx = (sx + ex) / 2 + nx * bend;
          const cy = (sy + ey) / 2 + ny * bend;
          const d = `M ${sx.toFixed(1)} ${sy.toFixed(1)} Q ${cx.toFixed(1)} ${cy.toFixed(1)} ${ex.toFixed(1)} ${ey.toFixed(1)}`;
          const casing = makeSvg("path", "guide-connector-casing");
          casing.setAttribute("d", d);
          const line = makeSvg("path", "guide-connector");
          line.setAttribute("d", d);
          line.setAttribute("marker-end", "url(#lf-guide-arrow)");
          frag.append(casing, line);
        }
        connectorsGroup.replaceChildren(frag);
        connectorsSvg.dataset.on = "true";
      } else {
        if (connectorsGroup.childElementCount > 0) connectorsGroup.replaceChildren();
        connectorsSvg.dataset.on = "false";
      }

      // Render drag dashed Bézier trail.
      if (dragState.active) {
        const { fromX, fromY, toX, toY } = dragState;
        const dx = toX - fromX;
        const dy = toY - fromY;
        const dist = Math.hypot(dx, dy);
        let nx = dist > 1 ? -dy / dist : 0;
        let ny = dist > 1 ? dx / dist : -1;
        if (ny > 0.25) {
          nx = -nx;
          ny = -ny;
        }
        const bend = Math.min(48, Math.max(14, dist * 0.15));
        const cx = (fromX + toX) / 2 + nx * bend;
        const cy = (fromY + toY) / 2 + ny * bend;
        const d = `M ${fromX.toFixed(1)} ${fromY.toFixed(1)} Q ${cx.toFixed(1)} ${cy.toFixed(1)} ${toX.toFixed(1)} ${toY.toFixed(1)}`;
        dragCasing.setAttribute("d", d);
        dragPath.setAttribute("d", d);
        dragOriginHalo.setAttribute("cx", fromX.toFixed(1));
        dragOriginHalo.setAttribute("cy", fromY.toFixed(1));
        dragOrigin.setAttribute("cx", fromX.toFixed(1));
        dragOrigin.setAttribute("cy", fromY.toFixed(1));
        dragDest.setAttribute("cx", toX.toFixed(1));
        dragDest.setAttribute("cy", toY.toFixed(1));
        dragSvg.dataset.still = dragState.still ? "true" : "false";
        dragSvg.dataset.on = "true";
      } else {
        dragSvg.dataset.on = "false";
      }

      // Position active scroll indicators clamped within viewport bounds.
      for (const entry of activeScrolls) {
        const sx = clamp(entry.x, 28, vw - 28);
        const sy = clamp(entry.y, 28, vh - 28);
        entry.el.style.transform = `translate3d(${Math.round(sx)}px, ${Math.round(sy)}px, 0)`;
        entry.el.dataset.on = "true";
      }

      // Position floating typing pulse badge clamped within viewport bounds.
      if (typeState.active) {
        const bx = clamp(typeState.x + 12, EDGE_MARGIN, vw - Math.max(1, typeW) - EDGE_MARGIN);
        const by = clamp(typeState.y - Math.max(28, typeH) - 10, EDGE_MARGIN, vh - Math.max(28, typeH) - EDGE_MARGIN);
        const progress = clamp(typeState.length / 48, 0.14, 1);
        typeBadge.style.transform = `translate3d(${Math.round(bx)}px, ${Math.round(by)}px, 0)`;
        typeFill.style.transform = `scaleX(${progress.toFixed(3)})`;
        typeBadge.dataset.on = "true";
      } else {
        typeBadge.dataset.on = "false";
      }

      // Position Set-of-Mark preview badges projecting 0..1000 coords cleanly to vw/vh.
      if (somActive && somNodes.length > 0) {
        for (let i = 0; i < somItems.length; i++) {
          const item = somItems[i];
          const node = somNodes[i];
          if (!item || !node) continue;
          const px = clamp((item.x / 1000) * vw, SOM_MARGIN, vw - SOM_MARGIN);
          const py = clamp((item.y / 1000) * vh, SOM_MARGIN, vh - SOM_MARGIN);
          node.style.transform = `translate3d(${Math.round(px)}px, ${Math.round(py)}px, 0) translate(-50%, -50%)`;
        }
        somLayer.dataset.on = "true";
      } else {
        somLayer.dataset.on = "false";
      }

      scheduleUnfreeze();
    };

    const scheduleLayout = () => {
      if (layoutRaf || disposed) return;
      layoutRaf = requestAnimationFrame(flushLayout);
    };

    const fadeAndRemoveLayer = (pin: Pin) => {
      clearTimeout(pin.targetTimer);
      clearTimeout(pin.noteTimer);
      pin.targetTimer = undefined;
      pin.noteTimer = undefined;
      pin.el.ring.dataset.on = "false";
      pin.el.chip.dataset.on = "false";
      pin.el.note.dataset.on = "false";
      pin.el.noteDot.dataset.on = "false";
      pin.el.stepBadge.dataset.on = "false";
      pendingUnfreeze.delete(pin);
      trackTimeout(() => {
        pin.el.layer.remove();
      }, EXIT_MS);
    };

    const removePin = (id: string) => {
      const pin = pins.get(id);
      if (!pin) return;
      pins.delete(id);
      fadeAndRemoveLayer(pin);
      syncGuideAttr();
      scheduleLayout();
    };

    const ensurePin = (id: string): Pin => {
      const existing = pins.get(id);
      if (existing) return existing;

      if (pins.size >= MAX_PINS) {
        let candidate: Pin | undefined;
        for (const entry of pins.values()) {
          if (!entry.persist && (!candidate || entry.order < candidate.order)) {
            candidate = entry;
          }
        }
        if (!candidate) {
          for (const entry of pins.values()) {
            if (!candidate || entry.order < candidate.order) {
              candidate = entry;
            }
          }
        }
        if (candidate) removePin(candidate.id);
      }

      const el = createPinElements(id);
      pinsLayer.append(el.layer);
      const pin: Pin = {
        id,
        target: null,
        note: null,
        persist: false,
        step: null,
        order: nextOrder++,
        shown: false,
        targetTimer: undefined,
        noteTimer: undefined,
        el,
      };
      pins.set(id, pin);
      return pin;
    };

    const clearPinTarget = (id: string) => {
      const pin = pins.get(id);
      if (!pin) return;
      clearTimeout(pin.targetTimer);
      pin.targetTimer = undefined;
      pin.target = null;
      pin.shown = false;
      pin.el.ring.dataset.on = "false";
      pin.el.chip.dataset.on = "false";
      if (!pin.note) {
        removePin(id);
      } else {
        scheduleLayout();
      }
    };

    const clearPinNote = (id: string) => {
      const pin = pins.get(id);
      if (!pin) return;
      clearTimeout(pin.noteTimer);
      pin.noteTimer = undefined;
      pin.note = null;
      pin.el.note.dataset.on = "false";
      pin.el.noteDot.dataset.on = "false";
      if (!pin.target) {
        removePin(id);
      } else {
        scheduleLayout();
      }
    };

    const showTarget = (event: Extract<OverlayEvent, { kind: "target" }>) => {
      const id = event.id ?? DEFAULT_PIN_ID;
      const pin = ensurePin(id);
      pin.order = nextOrder++;
      const target: TargetData = {
        x: event.x,
        y: event.y,
        width: event.width,
        height: event.height,
        label: event.label,
      };
      if (pin.note && !nearRect(target, pin.note.x, pin.note.y, 48)) {
        clearTimeout(pin.noteTimer);
        pin.noteTimer = undefined;
        pin.note = null;
      }
      pin.target = target;
      pin.el.chipText.textContent = event.label;
      pin.persist = Boolean(event.persist);
      if (event.step !== undefined) {
        pin.step = normalizeStep(event.step);
      } else if (!pin.note) {
        pin.step = null;
      }
      clearTimeout(pin.targetTimer);
      pin.targetTimer = pin.persist
        ? undefined
        : setTimeout(() => clearPinTarget(id), TARGET_IDLE_MS);
      syncGuideAttr();
      scheduleLayout();
    };

    const showNote = (event: Extract<OverlayEvent, { kind: "note" }>) => {
      const id = event.id ?? DEFAULT_PIN_ID;
      const pin = ensurePin(id);
      pin.order = nextOrder++;
      if (pin.target && !nearRect(pin.target, event.x, event.y, 80)) {
        clearTimeout(pin.targetTimer);
        pin.targetTimer = undefined;
        pin.target = null;
        pin.shown = false;
      }
      pin.note = { x: event.x, y: event.y, text: event.text };
      pin.el.noteText.textContent = event.text;
      if (event.persist !== undefined) {
        pin.persist = event.persist;
      }
      if (event.step !== undefined) {
        pin.step = normalizeStep(event.step);
      }
      clearTimeout(pin.noteTimer);
      pin.noteTimer = pin.persist
        ? undefined
        : setTimeout(() => clearPinNote(id), NOTE_IDLE_MS);
      syncGuideAttr();
      scheduleLayout();
    };

    const dismissGuide = (id?: string) => {
      if (id !== undefined) {
        removePin(id);
        return;
      }
      const toRemove: string[] = [];
      for (const pin of pins.values()) {
        if (pin.persist) toRemove.push(pin.id);
      }
      for (const pinId of toRemove) {
        removePin(pinId);
      }
    };

    const showClick = (x: number, y: number, still = false) => {
      const click = makeEl("div", "click-fx");
      click.style.transform = `translate3d(${Math.round(x)}px, ${Math.round(y)}px, 0)`;
      if (still) click.dataset.still = "true";

      const ring = makeEl("i", "ripple");
      const cross = makeEl("i", "crosshair");
      click.append(ring, cross);

      ripplesLayer.append(click);
      while (ripplesLayer.childElementCount > MAX_RIPPLES) {
        ripplesLayer.firstElementChild?.remove();
      }

      if (!still) {
        let removed = false;
        const remove = () => {
          if (removed) return;
          removed = true;
          click.remove();
        };
        ring.addEventListener("animationend", remove, { once: true });
        trackTimeout(remove, CLICK_CLEANUP_MS);

        const defaultPin = pins.get(DEFAULT_PIN_ID);
        if (defaultPin && defaultPin.target && !defaultPin.persist) {
          clearTimeout(defaultPin.targetTimer);
          defaultPin.targetTimer = setTimeout(
            () => clearPinTarget(DEFAULT_PIN_ID),
            TARGET_AFTER_CLICK_MS,
          );
        }
      }
    };

    const showScroll = (
      x: number,
      y: number,
      direction: "up" | "down" | "left" | "right",
      still = false,
    ) => {
      const el = makeEl("div", "scroll-fx");
      el.dataset.dir = direction;
      el.dataset.on = "false";
      if (still) el.dataset.still = "true";
      el.append(createScrollIcon());

      const entry: ScrollEntry = { el, x, y, still };
      activeScrolls.add(entry);
      scrollsLayer.append(el);
      while (scrollsLayer.childElementCount > MAX_SCROLLS) {
        const oldest = scrollsLayer.firstElementChild;
        if (!oldest) break;
        for (const item of activeScrolls) {
          if (item.el === oldest) {
            activeScrolls.delete(item);
            break;
          }
        }
        oldest.remove();
      }

      if (!still) {
        let removed = false;
        const remove = () => {
          if (removed) return;
          removed = true;
          activeScrolls.delete(entry);
          el.remove();
        };
        el.addEventListener("animationend", remove, { once: true });
        trackTimeout(remove, SCROLL_CLEANUP_MS);
      }

      scheduleLayout();
    };

    const showType = (x: number, y: number, length: number, still = false) => {
      const count = Math.max(0, Math.round(length));
      typeState = { x, y, length: count, active: true };
      typeCount.textContent = count === 1 ? "1 char" : `${count} chars`;
      typeBadge.dataset.still = still ? "true" : "false";
      clearTimeout(typeTimer);
      if (!still) {
        const holdMs = clamp(900 + count * 22, 1100, 2600);
        typeTimer = setTimeout(() => {
          typeState.active = false;
          scheduleLayout();
        }, holdMs);
      }
      scheduleLayout();
    };

    const showDrag = (fromX: number, fromY: number, toX: number, toY: number, still = false) => {
      dragState = { fromX, fromY, toX, toY, active: true, still };
      clearTimeout(dragTimer);
      if (!still) {
        dragTimer = setTimeout(() => {
          dragState.active = false;
          scheduleLayout();
        }, DRAG_IDLE_MS);
      }
      scheduleLayout();
    };

    const showSomPreview = (items: ScreenItem[], active: boolean) => {
      if (!active || items.length === 0) {
        somActive = false;
        somItems = [];
        somNodes = [];
        somLayer.dataset.on = "false";
        trackTimeout(() => {
          if (!somActive) somLayer.replaceChildren();
        }, EXIT_MS);
        return;
      }

      somActive = true;
      somItems = items;
      const frag = document.createDocumentFragment();
      somNodes = items.map((item, idx) => {
        const badge = makeEl("span", "som-badge");
        badge.textContent = String(item.id ?? idx + 1);
        if (item.editable) badge.dataset.editable = "true";
        frag.append(badge);
        return badge;
      });
      somLayer.replaceChildren(frag);
      scheduleLayout();
    };

    const clearAll = () => {
      for (const pin of pins.values()) {
        clearTimeout(pin.targetTimer);
        clearTimeout(pin.noteTimer);
      }
      pins.clear();
      pendingUnfreeze.clear();
      for (const timer of cleanupTimers) clearTimeout(timer);
      cleanupTimers.clear();
      clearTimeout(dragTimer);
      clearTimeout(typeTimer);
      dragTimer = undefined;
      typeTimer = undefined;
      dragState.active = false;
      typeState.active = false;
      activeScrolls.clear();
      somActive = false;
      somItems = [];
      somNodes = [];

      pinsLayer.replaceChildren();
      connectorsGroup.replaceChildren();
      connectorsSvg.dataset.on = "false";
      dragSvg.dataset.on = "false";
      ripplesLayer.replaceChildren();
      scrollsLayer.replaceChildren();
      typeBadge.dataset.on = "false";
      somLayer.dataset.on = "false";
      somLayer.replaceChildren();
      root.dataset.guide = "false";
    };

    const setPhase = (phase: Phase) => {
      root.dataset.phase = glow ? phase : "off";
      root.dataset.realPhase = phase;
      if (phase === "off") clearAll();
    };

    const handle = (event: OverlayEvent) => {
      switch (event.kind) {
        case "target":
          showTarget(event);
          break;
        case "click":
          showClick(event.x, event.y);
          break;
        case "scroll":
          showScroll(event.x, event.y, event.direction);
          break;
        case "type":
          showType(event.x, event.y, event.length);
          break;
        case "drag":
          showDrag(event.fromX, event.fromY, event.toX, event.toY);
          break;
        case "note":
          showNote(event);
          break;
        case "som_preview":
          showSomPreview(event.items, event.active);
          break;
        case "dismiss":
          dismissGuide(event.id);
          break;
        case "phase":
          setPhase(event.phase);
          break;
        case "clear":
          clearAll();
          break;
        default: {
          const _exhaustive: never = event;
          return _exhaustive;
        }
      }
    };

    const onResize = () => scheduleLayout();
    window.addEventListener("resize", onResize);

    const unlisten = [on("overlay", handle)];
    if (inTauri) {
      const applyGlow = (value: boolean) => {
        glow = value;
        const raw = root.dataset.realPhase ?? "off";
        setPhase(isPhase(raw) ? raw : "off");
      };
      shell.configGet().then((config) => applyGlow(config.glow), () => {});
      unlisten.push(on("config-changed", (config) => applyGlow(config.glow)));
    } else {
      // Headless QA mock modes: ?demo=som | ?demo=guide | ?demo=acting | ?demo=1
      const params = new URLSearchParams(location.search);
      const bg = params.get("bg");
      if (bg !== "transparent") {
        document.body.dataset.testBg = bg === "light" ? "light" : "dark";
      }
      const demo = params.get("demo");
      const phaseParam = params.get("phase");
      const defaultPhase: Phase =
        demo === "som" || demo === "guide" ? "listening" : "acting";
      const vw = Math.max(640, window.innerWidth);
      const vh = Math.max(420, window.innerHeight);

      handle({
        kind: "phase",
        phase: isPhase(phaseParam) ? phaseParam : defaultPhase,
      });

      if (demo === "som") {
        const items: ScreenItem[] = [
          { id: 1, name: "Logo", role: "link", x: 52, y: 54, editable: false },
          { id: 2, name: "Buscar", role: "searchbox", x: 460, y: 54, editable: true },
          { id: 3, name: "Perfil", role: "button", x: 940, y: 54, editable: false },
          { id: 4, name: "Início", role: "button", x: 96, y: 170, editable: false },
          { id: 5, name: "Biblioteca", role: "button", x: 96, y: 245, editable: false },
          { id: 6, name: "Configurações", role: "button", x: 96, y: 320, editable: false },
          { id: 7, name: "Novo projeto", role: "button", x: 340, y: 220, editable: false },
          { id: 8, name: "Nome", role: "textbox", x: 540, y: 295, editable: true },
          { id: 9, name: "Descrição", role: "textbox", x: 540, y: 390, editable: true },
          { id: 10, name: "Salvar", role: "button", x: 640, y: 495, editable: false },
          { id: 11, name: "Anterior", role: "button", x: 310, y: 740, editable: false },
          { id: 12, name: "Próximo", role: "button", x: 740, y: 740, editable: false },
          { id: 13, name: "Ajuda", role: "button", x: 18, y: 970, editable: false },
          { id: 14, name: "Status", role: "button", x: 985, y: 970, editable: false },
        ];
        handle({ kind: "som_preview", items, active: true });
      } else if (demo === "guide") {
        const x1 = Math.round(vw * 0.14);
        const y1 = Math.round(vh * 0.24);
        const x2 = Math.round(vw * 0.44);
        const y2 = Math.round(vh * 0.44);
        const x3 = Math.round(vw * 0.72);
        const y3 = Math.round(vh * 0.28);
        handle({ kind: "target", id: "guide-1", step: 1, persist: true, x: x1, y: y1, width: 148, height: 38, label: "Configurações" });
        handle({ kind: "note", id: "guide-1", step: 1, persist: true, x: x1 + 74, y: y1 + 19, text: "Abra as configurações do app" });
        handle({ kind: "target", id: "guide-2", step: 2, persist: true, x: x2, y: y2, width: 164, height: 40, label: "Conta e segurança" });
        handle({ kind: "note", id: "guide-2", step: 2, persist: true, x: x2 + 82, y: y2 + 20, text: "Entre na aba de segurança" });
        handle({ kind: "target", id: "guide-3", step: 3, persist: true, x: x3, y: y3, width: 136, height: 38, label: "Trocar senha" });
        handle({ kind: "note", id: "guide-3", step: 3, persist: true, x: x3 + 68, y: y3 + 19, text: "Clique aqui para salvar a nova senha" });
      } else if (demo === "acting") {
        const tx = Math.round(vw * 0.18);
        const ty = Math.round(vh * 0.25);
        handle({ kind: "target", id: "act-target", x: tx, y: ty, width: 148, height: 40, label: "Biblioteca" });
        showClick(Math.round(vw * 0.46), Math.round(vh * 0.34), true);
        showScroll(Math.round(vw * 0.76), Math.round(vh * 0.34), "down", true);
        showType(Math.round(vw * 0.28), Math.round(vh * 0.62), 24, true);
        showDrag(
          Math.round(vw * 0.56),
          Math.round(vh * 0.66),
          Math.round(vw * 0.8),
          Math.round(vh * 0.54),
          true,
        );
      } else if (demo === "1") {
        handle({ kind: "target", x: Math.round(vw * 0.22), y: Math.round(vh * 0.28), width: 132, height: 36, label: "Biblioteca" });
        showClick(Math.round(vw * 0.48), Math.round(vh * 0.38), true);
        handle({ kind: "note", x: Math.round(vw * 0.6), y: Math.round(vh * 0.58), text: "É aqui que você troca a senha" });
      }
    }

    return () => {
      disposed = true;
      window.removeEventListener("resize", onResize);
      if (layoutRaf) cancelAnimationFrame(layoutRaf);
      if (unfreezeRaf) cancelAnimationFrame(unfreezeRaf);
      clearAll();
      for (const stop of unlisten) void stop.then((off) => off());
    };
  });

  return (
    <div className="overlay" ref={rootRef} data-phase="off" data-guide="false" aria-hidden="true">
      {/* Crisp fixed SVG viewport frame + non-stretched corner reticles */}
      <div className="frame">
        <svg className="frame-svg" viewBox="0 0 100 100" preserveAspectRatio="none">
          <rect className="frame-aura" x="0" y="0" width="100" height="100" fill="none" vectorEffect="non-scaling-stroke" />
          <rect className="frame-glow" x="0" y="0" width="100" height="100" fill="none" vectorEffect="non-scaling-stroke" />
          <rect className="frame-hairline" x="0" y="0" width="100" height="100" fill="none" vectorEffect="non-scaling-stroke" />
        </svg>
        <svg className="frame-corner tl" width="24" height="24" viewBox="0 0 24 24">
          <path d="M1 17V1H17" fill="none" vectorEffect="non-scaling-stroke" />
          <path d="M5 10V5H10" className="tick" fill="none" vectorEffect="non-scaling-stroke" />
        </svg>
        <svg className="frame-corner tr" width="24" height="24" viewBox="0 0 24 24">
          <path d="M7 1H23V17" fill="none" vectorEffect="non-scaling-stroke" />
          <path d="M14 5H19V10" className="tick" fill="none" vectorEffect="non-scaling-stroke" />
        </svg>
        <svg className="frame-corner bl" width="24" height="24" viewBox="0 0 24 24">
          <path d="M1 7V23H17" fill="none" vectorEffect="non-scaling-stroke" />
          <path d="M5 14V19H10" className="tick" fill="none" vectorEffect="non-scaling-stroke" />
        </svg>
        <svg className="frame-corner br" width="24" height="24" viewBox="0 0 24 24">
          <path d="M7 23H23V7" fill="none" vectorEffect="non-scaling-stroke" />
          <path d="M14 19H19V14" className="tick" fill="none" vectorEffect="non-scaling-stroke" />
        </svg>
      </div>

      {/* Quadratic Bézier step-guide connector layer */}
      <svg className="connectors-svg" data-part="connectors-svg" data-on="false">
        <defs>
          <marker
            id="lf-guide-arrow"
            viewBox="0 0 10 10"
            refX="8.5"
            refY="5"
            markerWidth="7"
            markerHeight="7"
            orient="auto"
          >
            <path className="guide-arrow-head" d="M 1 1.5 L 8.5 5 L 1 8.5 z" />
          </marker>
        </defs>
        <g data-part="connectors" />
      </svg>

      {/* Drag action dashed Bézier trail */}
      <svg className="drag-svg" data-part="drag-svg" data-on="false">
        <defs>
          <marker
            id="lf-drag-arrow"
            viewBox="0 0 10 10"
            refX="8.5"
            refY="5"
            markerWidth="8"
            markerHeight="8"
            orient="auto"
          >
            <path className="drag-arrow-head" d="M 1 1.2 L 8.5 5 L 1 8.8 z" />
          </marker>
        </defs>
        <path className="drag-casing" data-part="drag-casing" />
        <path className="drag-path" data-part="drag-path" markerEnd="url(#lf-drag-arrow)" />
        <circle className="drag-origin-halo" data-part="drag-origin-halo" r="9" />
        <circle className="drag-origin" data-part="drag-origin" r="4" />
        <circle className="drag-dest" data-part="drag-dest" r="7" />
      </svg>

      {/* Bounded 8-pin pool for targets, chips, notes, and step badges */}
      <div className="pins-layer" data-part="pins" />

      {/* Transient click ripples + crosshair pulses */}
      <div className="fx-layer" data-part="ripples" />

      {/* Directional scroll chevrons */}
      <div className="fx-layer" data-part="scrolls" />

      {/* Floating typing caret / char-count pulse badge */}
      <div className="type-badge" data-part="type-badge" data-on="false">
        <i className="type-caret" />
        <div className="type-body">
          <span className="type-count" data-part="type-count" />
          <div className="type-track">
            <div className="type-fill" data-part="type-fill" />
          </div>
        </div>
      </div>

      {/* Translucent Set-of-Mark preview badges (0..1000 -> vw/vh) */}
      <div className="som-layer" data-part="som" data-on="false" />
    </div>
  );
}

const root = document.getElementById("root");
if (root) createRoot(root).render(<Overlay />);
