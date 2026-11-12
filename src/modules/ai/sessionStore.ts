import { useSyncExternalStore } from "react";
import { listen } from "@tauri-apps/api/event";
import { SESSIONS_ENDED_EVENT, setBackgroundSessions } from "../../app/backgroundSessions";
import type { PtyCommand } from "../ssh/api";

/**
 * The AI page's agent sessions, outside React so they outlive the page — the
 * same arrangement as the Terminal and SFTP pages. Leaving the page keeps the
 * agents running (their terminals are `persist`ed, and the sidebar shows how
 * many are still going); coming back shows every tab again, the one that was
 * in front still in front. A session ends when its tab is closed, or when
 * DevsPro closes.
 */

/** One agent running (or its installer) in its own tab. */
export interface AgentSession {
  id: string;
  agentId: string;
  title: string;
  command: PtyCommand;
  kind: "run" | "install";
  exited: boolean;
}

/** The tab in front: the agents catalog, or one running session. */
export type AgentView = "agents" | { session: string };

interface AiState {
  sessions: AgentSession[];
  view: AgentView;
}

const EMPTY: AiState = { sessions: [], view: "agents" };

let state: AiState = EMPTY;
const listeners = new Set<() => void>();

function set(next: AiState) {
  state = next;
  setBackgroundSessions("ai", state.sessions.filter((s) => !s.exited).length);
  for (const listener of listeners) listener();
}

/**
 * Ends the kept terminals of sessions that are gone. One whose terminal is
 * still mounted is skipped here and ends when the page unmounts it (see
 * `endTerminalSession`), which is why the page calls this too, after it
 * re-renders. Imported lazily: xterm.js only loads once a session runs.
 */
export function endAgentTerminals(ids: string[]) {
  if (ids.length === 0) return;
  void import("../../ui/Terminal")
    .then(({ endTerminalSession }) => ids.forEach(endTerminalSession))
    .catch(() => undefined);
}

export function useAiSessions(): AiState {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    () => state,
  );
}

/** Opens a session's tab and brings it to the front. */
export function addAgentSession(session: AgentSession) {
  set({ sessions: [...state.sessions, session], view: { session: session.id } });
}

/**
 * Closes a session's tab, ending its process. Like an editor, the neighbour to
 * the left takes over if it was in front, else the catalog.
 */
export function closeAgentSession(id: string) {
  const index = state.sessions.findIndex((s) => s.id === id);
  if (index < 0) return;
  const sessions = state.sessions.filter((s) => s.id !== id);
  let view = state.view;
  if (view !== "agents" && view.session === id) {
    const next = sessions[Math.max(0, index - 1)];
    view = next ? { session: next.id } : "agents";
  }
  set({ sessions, view });
  endAgentTerminals([id]);
}

/** The agent's process ended — reported even while the page is away. */
export function markAgentExited(id: string) {
  if (!state.sessions.some((s) => s.id === id && !s.exited)) return;
  set({ ...state, sessions: state.sessions.map((s) => (s.id === id ? { ...s, exited: true } : s)) });
}

export function setAgentView(view: AgentView) {
  set({ ...state, view });
}

// The main window was closed (to the tray): the backend has ended every
// agent's process with it, so their tabs go too.
try {
  void listen(SESSIONS_ENDED_EVENT, () => {
    const ids = state.sessions.map((s) => s.id);
    set(EMPTY);
    endAgentTerminals(ids);
  }).catch(() => undefined);
} catch {
  /* no backend (plain `vite` dev, tests) */
}

/** Back to no sessions and the catalog in front. For tests. */
export function resetAiSessions() {
  set(EMPTY);
}
