import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";

const handlers = vi.hoisted(() => new Map<string, () => void>());
const state = vi.hoisted(() => ({ pending: [] as unknown[] }));
const invoke = vi.hoisted(() =>
  vi.fn(async (command: string, _args?: unknown): Promise<unknown> => {
    if (command === "mcp_approvals_pending") return state.pending;
    return undefined;
  }),
);
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: (event: string, handler: () => void) => {
    handlers.set(event, handler);
    return Promise.resolve(() => handlers.delete(event));
  },
}));

import { McpApprovals } from "./McpApprovals";

const request = {
  id: "r1",
  clientId: "claude-code",
  clientName: "Claude Code",
  tool: "workers_delete",
  title: "Delete a worker",
  description: "Stops a background worker if it is running and deletes it and its log.",
  module: "workers",
  tier: "destructive",
  arguments: { id: "queue", password: "***" },
  expiresAt: new Date(Date.now() + 120_000).toISOString(),
};

const settle = () => act(async () => undefined);

beforeEach(() => {
  cleanup();
  invoke.mockClear();
  handlers.clear();
  state.pending = [];
});

describe("McpApprovals", () => {
  it("shows nothing while no agent is waiting", async () => {
    render(<McpApprovals />);
    await settle();
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("shows who wants what, with the arguments, and sends each answer", async () => {
    for (const [label, answer] of [
      ["Allow once", "allow_once"],
      ["Always allow", "always_allow"],
      ["Deny", "deny"],
    ] as const) {
      cleanup();
      invoke.mockClear();
      state.pending = [request];
      render(<McpApprovals />);
      await settle();
      expect(screen.getByText("Allow Claude Code to delete a worker?")).toBeDefined();
      expect(screen.getByText("Deletes or overwrites")).toBeDefined();
      expect(screen.getByText(/"password": "\*\*\*"/)).toBeDefined();

      state.pending = [];
      fireEvent.click(screen.getByRole("button", { name: label }));
      await settle();
      expect(invoke).toHaveBeenCalledWith("mcp_approval_answer", { id: "r1", answer });
      expect(screen.queryByText("Allow Claude Code to delete a worker?")).toBeNull();
    }
  });

  it("reloads when the backend says the list changed", async () => {
    render(<McpApprovals />);
    await settle();
    state.pending = [request];
    await act(async () => handlers.get("mcp://approvals-changed")?.());
    await settle();
    expect(screen.getByText("Allow Claude Code to delete a worker?")).toBeDefined();
  });

  it("asks how to quit, and can block agents from starting DevsPro again", async () => {
    render(<McpApprovals />);
    await settle();
    await act(async () => handlers.get("mcp://confirm-quit")?.());
    expect(screen.getByText("Quit DevsPro?")).toBeDefined();
    fireEvent.click(screen.getByRole("button", { name: "Quit and block agents" }));
    await settle();
    expect(invoke).toHaveBeenCalledWith("mcp_quit", { blockAgents: true });
  });
});
