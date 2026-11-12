import { useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

/**
 * The idle timeout for remote sessions (`src-tauri/src/modules/ssh/idle.rs`):
 * its setting, the events it sends, and why each session it closed was
 * closed — kept here, outside React, so a terminal closed while its page was
 * away still says why when the page comes back.
 */

/** Minutes; "0" or nothing is Never. */
export const IDLE_TIMEOUT_KEY = "ssh.idle_timeout_minutes";

export const IDLE_TIMEOUT_OPTIONS = [
  { value: "0", label: "Never" },
  { value: "15", label: "15 minutes" },
  { value: "30", label: "30 minutes" },
  { value: "60", label: "1 hour" },
  { value: "120", label: "2 hours" },
  { value: "240", label: "4 hours" },
];

export interface IdleSession {
  id: string;
  kind: "ssh" | "sftp";
  name: string;
}

export interface IdleWarning {
  sessions: IdleSession[];
  seconds: number;
}

export interface IdleClosed {
  id: string;
  kind: "ssh" | "sftp";
  reason: string;
}

/** Stay connected: these sessions count as just used. */
export const remoteKeepAlive = (ids: string[]) => invoke<void>("remote_keep_alive", { ids });

export const onIdleWarning = (cb: (w: IdleWarning) => void) =>
  listen<IdleWarning>("remote:idle-warning", (e) => cb(e.payload));
export const onIdleClosed = (cb: (c: IdleClosed) => void) =>
  listen<IdleClosed>("remote:idle-closed", (e) => cb(e.payload));

/* ---- why each session was closed ---- */

let reasons: Record<string, string> = {};
const listeners = new Set<() => void>();

function record(id: string, reason: string) {
  reasons = { ...reasons, [id]: reason };
  for (const listener of listeners) listener();
}

/** Session id -> why the idle timeout closed it. */
export function useIdleReasons(): Record<string, string> {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    () => reasons,
  );
}

try {
  void onIdleClosed(({ id, reason }) => record(id, reason)).catch(() => undefined);
} catch {
  /* no backend (plain `vite` dev, tests) */
}

/** For tests. */
export function recordIdleReason(id: string, reason: string) {
  record(id, reason);
}
