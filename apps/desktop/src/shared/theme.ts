import { inTauri, shell } from "./bridge.ts";
import type { ThemeMode, UiDensity } from "./types.ts";

const THEME_STORAGE_KEY = "lowfly-theme";

function isThemeMode(value: string | null): value is ThemeMode {
  return value === "system" || value === "dark" || value === "light";
}

function toColorSchemeMeta(theme: ThemeMode): "dark" | "light" | "light dark" {
  return theme === "dark" || theme === "light" ? theme : "light dark";
}

export function readInitialTheme(): ThemeMode {
  const param = new URLSearchParams(globalThis.location?.search ?? "").get("theme");
  if (isThemeMode(param)) return param;
  try {
    const stored = globalThis.localStorage?.getItem(THEME_STORAGE_KEY) ?? null;
    if (isThemeMode(stored)) return stored;
  } catch {
    // Storage may be unavailable; fall back to following the OS scheme.
  }
  return "system";
}

export function syncWindowTheme(theme: ThemeMode): void {
  if (!inTauri) return;
  void shell.windowSetTheme(theme).catch(() => {});
}

export function applyTheme(theme: ThemeMode, density?: UiDensity, highContrast?: boolean): void {
  if (typeof document !== "undefined") {
    let meta = document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]');
    if (!meta && document.head) {
      meta = document.createElement("meta");
      meta.name = "color-scheme";
      document.head.appendChild(meta);
    }
    if (meta) {
      meta.content = toColorSchemeMeta(theme);
    }
    if (density !== undefined) {
      document.documentElement.dataset.density = density;
    }
    if (highContrast !== undefined) {
      if (highContrast) {
        document.documentElement.dataset.contrast = "high";
      } else {
        delete document.documentElement.dataset.contrast;
      }
    }
  }
  try {
    globalThis.localStorage?.setItem(THEME_STORAGE_KEY, theme);
  } catch {
    // Persist best-effort; theme still applies to the active document.
  }
  syncWindowTheme(theme);
}
