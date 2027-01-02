import type { ActResult, ActionVerification, ToolCall } from "../shared/types.ts";

export type ToolClass = "read" | "memory" | "guide" | "mutate";

const RING_SIZE = 5;

const STRONG_EVIDENCE = new Set([
  "uia_value_changed",
  "toggle_changed",
  "focus_changed",
  "scroll_changed",
  "window_changed",
]);

const CAPTURE_FAILURE_REASONS = new Set(["capture_failed", "observe_failed", "screen_unavailable"]);

export function classifyTool(name: string): ToolClass {
  if (name === "look" || name === "read_clipboard") return "read";
  if (name === "recall_memory" || name === "save_memory" || name === "recall_session_history") return "memory";
  if (name === "point_at" || name === "highlight" || name === "show_guide" || name === "dismiss_guide") return "guide";
  return "mutate";
}

function stableStringify(value: unknown): string {
  if (value === null || typeof value !== "object") return JSON.stringify(value);
  if (Array.isArray(value)) return `[${value.map((item) => (item === undefined ? "null" : stableStringify(item))).join(",")}]`;
  const record = value as Record<string, unknown>;
  const entries = Object.keys(record)
    .sort()
    .filter((key) => record[key] !== undefined)
    .map((key) => `${JSON.stringify(key)}:${stableStringify(record[key])}`);
  return `{${entries.join(",")}}`;
}

function mapEvidence(result: ActResult): ActionVerification["evidence"] {
  const tags: ActionVerification["evidence"] = [];
  const push = (tag: ActionVerification["evidence"][number]) => {
    if (!tags.includes(tag)) tags.push(tag);
  };
  const raw = result.evidence ?? [];
  for (const item of raw) {
    if (item === "uia_value_changed" || item === "toggle_changed" || item === "scroll_changed" || item === "browser_url_verified") {
      push("uia");
    } else if (item === "focus_changed" || item === "window_changed") {
      push("focus");
    } else if (item === "frame_diff") {
      push("frame_diff");
    }
  }
  if (result.changed && !raw.length) push("frame_diff");
  if (result.focused) push("focus");
  return tags;
}

export interface TaskContext {
  goal: string;
  state: "idle" | "active" | "verified" | "blocked";
  lastActionKey: string | null;
  lastActionAttempts: number;
  lastWindow: string | null;
  recentActionKeys: string[];
}

export interface ActionLoop {
  readonly context: TaskContext;
  setGoal(goal: string): void;
  actionKey(call: ToolCall, window: string | null, frameTag: string): string;
  checkBefore(call: ToolCall, window: string | null, frameTag: string): { allowed: true; key: string } | { allowed: false; reasonCode: "loop_blocked"; detail: string };
  allowOneRetry(key: string): void;
  resetLastAction(): void;
  buildVerification(result: ActResult, beforeFrameId?: string, afterFrameId?: string, actionName?: string): ActionVerification;
  splitBatch(calls: ToolCall[]): { run: ToolCall[]; skipped: ToolCall[] };
}

/** Creates a task-local guard with canonicalized args and a 5-step per-goal attempt ring. */
export function createActionLoop(): ActionLoop {
  let retryKey: string | null = null;
  const context: TaskContext = {
    goal: "",
    state: "idle",
    lastActionKey: null,
    lastActionAttempts: 0,
    lastWindow: null,
    recentActionKeys: [],
  };
  const resetLastAction = () => {
    retryKey = null;
    context.lastActionKey = null;
    context.lastActionAttempts = 0;
    context.lastWindow = null;
    context.recentActionKeys = [];
  };
  const actionKey = (call: ToolCall, window: string | null, frameTag: string): string => {
    const input = JSON.stringify([context.goal, window ?? "", frameTag, call.name, stableStringify(call.args)]);
    let hash = 0x811c9dc5;
    for (const byte of new TextEncoder().encode(input)) {
      hash ^= byte;
      hash = Math.imul(hash, 0x01000193);
    }
    return (hash >>> 0).toString(16).padStart(8, "0");
  };
  return {
    context,
    setGoal(goal) {
      context.goal = goal;
      context.state = "active";
      resetLastAction();
    },
    actionKey,
    checkBefore(call, window, frameTag) {
      const key = actionKey(call, window, frameTag);
      if (classifyTool(call.name) !== "mutate") return { allowed: true, key };
      if (retryKey !== null && retryKey !== key) retryKey = null;
      if (context.recentActionKeys.includes(key)) {
        context.lastActionKey = key;
        if (retryKey === key) {
          retryKey = null;
          context.lastActionAttempts += 1;
          context.lastWindow = window;
          return { allowed: true, key };
        }
        context.lastActionAttempts += 1;
        return {
          allowed: false,
          reasonCode: "loop_blocked",
          detail: "blocked repeated identical action on unchanged screen; observe again or try a different strategy",
        };
      }
      context.recentActionKeys.push(key);
      if (context.recentActionKeys.length > RING_SIZE) context.recentActionKeys.shift();
      context.lastActionKey = key;
      context.lastActionAttempts = 1;
      context.lastWindow = window;
      return { allowed: true, key };
    },
    allowOneRetry(key) {
      if (context.lastActionKey === key && context.lastActionAttempts === 1 && context.recentActionKeys.includes(key)) {
        retryKey = key;
      }
    },
    resetLastAction,
    buildVerification(result, beforeFrameId, afterFrameId, actionName) {
      const rawEvidence = result.evidence ?? [];
      const hasStrongEvidence = rawEvidence.some((tag) => STRONG_EVIDENCE.has(tag));
      const hasFrameDiff = result.changed || rawEvidence.includes("frame_diff");
      const captureFailed = result.reasonCode ? CAPTURE_FAILURE_REASONS.has(result.reasonCode) : false;
      const evidence = mapEvidence(result);

      let visibleEffect: ActionVerification["visibleEffect"];
      let postcondition: ActionVerification["postcondition"];
      if (!result.ok) {
        visibleEffect = "unknown";
        postcondition = "not_met";
      } else if (actionName === "open_url") {
        visibleEffect = captureFailed ? "unknown" : hasStrongEvidence || hasFrameDiff ? "changed" : "unchanged";
        postcondition = rawEvidence.includes("browser_url_verified") ? "met" : "unknown";
      } else if (actionName === "wait" || (actionName && classifyTool(actionName) === "guide")) {
        visibleEffect = hasFrameDiff ? "changed" : "unchanged";
        postcondition = "met";
      } else if (hasStrongEvidence) {
        visibleEffect = "changed";
        postcondition = "met";
      } else if (hasFrameDiff) {
        visibleEffect = "changed";
        postcondition = "unknown";
      } else if (captureFailed || actionName === "system") {
        // Nobody looked at the screen: volume and media keys change nothing there.
        visibleEffect = "unknown";
        postcondition = "unknown";
      } else if (result.focused) {
        visibleEffect = "unchanged";
        postcondition = "unknown";
      } else {
        visibleEffect = "unchanged";
        postcondition = "not_met";
      }

      return {
        dispatch: result.ok ? "sent" : result.risk ? "rejected" : "failed",
        visibleEffect,
        postcondition,
        evidence,
        ...(beforeFrameId === undefined ? {} : { beforeFrameId }),
        ...(afterFrameId === undefined ? {} : { afterFrameId }),
      };
    },
    splitBatch(calls) {
      const nonMutate: ToolCall[] = [];
      const skipped: ToolCall[] = [];
      let firstMutation: ToolCall | null = null;
      for (const call of calls) {
        if (classifyTool(call.name) === "mutate") {
          if (firstMutation) skipped.push(call);
          else firstMutation = call;
        } else nonMutate.push(call);
      }
      return { run: firstMutation ? [...nonMutate, firstMutation] : nonMutate, skipped };
    },
  };
}
