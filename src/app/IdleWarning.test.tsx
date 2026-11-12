import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";

const handlers = vi.hoisted(() => new Map<string, (e: { payload: unknown }) => void>());
const invoke = vi.hoisted(() => vi.fn(async () => undefined));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: (event: string, handler: (e: { payload: unknown }) => void) => {
    handlers.set(event, handler);
    return Promise.resolve(() => handlers.delete(event));
  },
}));

import { IdleWarning } from "./IdleWarning";

const send = (event: string, payload: unknown) => act(() => handlers.get(event)?.({ payload }));

beforeEach(() => {
  cleanup();
  invoke.mockClear();
});

describe("IdleWarning", () => {
  it("says which sessions are about to go, and Stay connected keeps them", async () => {
    render(<IdleWarning />);
    await act(async () => undefined);
    // Mounted well before the warning: the countdown must still start at 60.
    vi.spyOn(Date, "now").mockReturnValue(Date.now() + 90_000);
    expect(screen.queryByText(/will disconnect/)).toBeNull();

    send("remote:idle-warning", {
      sessions: [
        { id: "t1", kind: "ssh", name: "web" },
        { id: "f1", kind: "sftp", name: "web" },
      ],
      seconds: 60,
    });
    expect(screen.getByText(/2 remote sessions will disconnect in 60 s/)).toBeDefined();
    expect(screen.getByText(/Nothing has happened on web for a while/)).toBeDefined();

    fireEvent.click(screen.getByRole("button", { name: "Stay connected" }));
    expect(invoke).toHaveBeenCalledWith("remote_keep_alive", { ids: ["t1", "f1"] });
    expect(screen.queryByText(/will disconnect/)).toBeNull();
  });

  it("goes away once the sessions it named have been closed", async () => {
    render(<IdleWarning />);
    await act(async () => undefined);
    send("remote:idle-warning", { sessions: [{ id: "t1", kind: "ssh", name: "db" }], seconds: 60 });
    expect(screen.getByText(/A remote session will disconnect/)).toBeDefined();
    send("remote:idle-closed", { id: "t1", kind: "ssh", reason: "Disconnected after 30 minutes without use." });
    expect(screen.queryByText(/will disconnect/)).toBeNull();
  });
});
