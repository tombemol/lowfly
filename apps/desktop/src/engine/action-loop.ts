import type { ActResult, ActionVerification, ToolCall } from "../shared/types.ts";

export type ToolClass = "read" | "memory" | "guide" | "mutate";

export function classifyTool(name: string): ToolClass {
  if (name === "look" || name === "read_clipboard") return "read";
  if (name === "recall_memory" || name === "save_memory") return "memory";
  if (name === "highlight" || name === "show_guide" || name === "dismiss_guide") return "guide";
  return "mutate";
}

export interface TaskContext {
  goal: string;
  state: "idle" | "active" | "verified" | "blocked";
  lastActionKey: string | null;
  lastActionAttempts: number;
  lastWindow: string | null;
}

export interface ActionLoop {
  readonly context: TaskContext;
  setGoal(goal: string): void;
  actionKey(call: ToolCall, window: string | null, frameTag: string): string;
  checkBefore(call: ToolCall, window: string | null, frameTag: string): { allowed: true; key: string } | { allowed: false; reasonCode: "loop_blocked"; detail: string };
  resetLastAction(): void;
  buildVerification(result: ActResult, beforeFrameId?: string, afterFrameId?: string): ActionVerification;
  splitBatch(calls: ToolCall[]): { run: ToolCall[]; skipped: ToolCall[] };
}

/** Creates a task-local guard. Only a hash of the last mutating call is retained. */
export function createActionLoop(): ActionLoop {
  const context: TaskContext = { goal: "", state: "idle", lastActionKey: null, lastActionAttempts: 0, lastWindow: null };
  const resetLastAction = () => {
    context.lastActionKey = null;
    context.lastActionAttempts = 0;
    context.lastWindow = null;
  };
  const actionKey = (call: ToolCall, window: string | null, frameTag: string): string => {
    const input = JSON.stringify([context.goal, window ?? "", frameTag, call.name, JSON.stringify(call.args)]);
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
      if (key === context.lastActionKey && context.lastActionAttempts >= 1) {
        return { allowed: false, reasonCode: "loop_blocked", detail: "blocked repeated identical action on unchanged screen; observe again or try a different strategy" };
      }
      context.lastActionKey = key;
      context.lastActionAttempts = 1;
      context.lastWindow = window;
      return { allowed: true, key };
    },
    resetLastAction,
    buildVerification(result, beforeFrameId, afterFrameId) {
      return {
        dispatch: result.ok ? "sent" : result.risk ? "rejected" : "failed",
        visibleEffect: result.ok ? (result.changed ? "changed" : "unchanged") : "unknown",
        postcondition: !result.ok ? "not_met" : result.changed || result.focused ? "unknown" : "not_met",
        evidence: [...(result.changed ? ["frame_diff" as const] : []), ...(result.focused ? ["focus" as const] : [])],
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
