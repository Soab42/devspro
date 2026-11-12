import { beforeEach, describe, expect, it, vi } from "vitest";
import { renderHook, waitFor } from "@testing-library/react";

const ended = vi.hoisted(() => ({ handler: null as null | (() => void), terminals: [] as string[] }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: (_event: string, handler: () => void) => {
    ended.handler = handler;
    return Promise.resolve(() => {});
  },
}));
vi.mock("../../ui/Terminal", () => ({
  endTerminalSession: (id: string) => ended.terminals.push(id),
}));

import { useBackgroundSessions } from "../../app/backgroundSessions";
import {
  type AgentSession,
  addAgentSession,
  closeAgentSession,
  markAgentExited,
  resetAiSessions,
  setAgentView,
  useAiSessions,
} from "./sessionStore";

function session(id: string, kind: AgentSession["kind"] = "run"): AgentSession {
  return { id, agentId: "claude", title: id, command: "local", kind, exited: false };
}

beforeEach(() => {
  resetAiSessions();
  ended.terminals = [];
});

describe("the AI session store", () => {
  it("keeps sessions outside the page and counts the running ones for the sidebar", () => {
    const store = renderHook(() => useAiSessions());
    const badge = renderHook(() => useBackgroundSessions("ai"));

    addAgentSession(session("a"));
    addAgentSession(session("b"));
    store.rerender();
    badge.rerender();
    expect(store.result.current.sessions.map((s) => s.id)).toEqual(["a", "b"]);
    expect(store.result.current.view).toEqual({ session: "b" });
    expect(badge.result.current).toBe(2);

    // Unmounting the page (the hook) loses nothing.
    store.unmount();
    const again = renderHook(() => useAiSessions());
    expect(again.result.current.sessions.map((s) => s.id)).toEqual(["a", "b"]);
    expect(again.result.current.view).toEqual({ session: "b" });
  });

  it("marks an exit, even with the page away, and stops counting it", () => {
    const badge = renderHook(() => useBackgroundSessions("ai"));
    addAgentSession(session("a"));
    addAgentSession(session("b", "install"));

    markAgentExited("b");
    badge.rerender();
    const { result } = renderHook(() => useAiSessions());
    expect(result.current.sessions.find((s) => s.id === "b")?.exited).toBe(true);
    expect(badge.result.current).toBe(1);

    markAgentExited("a");
    badge.rerender();
    expect(badge.result.current).toBe(0);
  });

  it("closing the tab in front hands over to its left neighbour, then the catalog, and ends its terminal", async () => {
    addAgentSession(session("a"));
    addAgentSession(session("b"));
    addAgentSession(session("c"));
    setAgentView({ session: "b" });

    closeAgentSession("b");
    const { result, rerender } = renderHook(() => useAiSessions());
    expect(result.current.sessions.map((s) => s.id)).toEqual(["a", "c"]);
    expect(result.current.view).toEqual({ session: "a" });
    await waitFor(() => expect(ended.terminals).toEqual(["b"]));

    // Closing one behind the front tab leaves the front tab alone.
    closeAgentSession("c");
    rerender();
    expect(result.current.view).toEqual({ session: "a" });

    closeAgentSession("a");
    rerender();
    expect(result.current.view).toBe("agents");
    expect(result.current.sessions).toEqual([]);
  });

  it("drops every session when DevsPro closes its window", async () => {
    const badge = renderHook(() => useBackgroundSessions("ai"));
    addAgentSession(session("a"));
    addAgentSession(session("b"));

    ended.handler?.();
    badge.rerender();
    const { result } = renderHook(() => useAiSessions());
    expect(result.current.sessions).toEqual([]);
    expect(result.current.view).toBe("agents");
    expect(badge.result.current).toBe(0);
    await waitFor(() => expect(ended.terminals.sort()).toEqual(["a", "b"]));
  });
});
