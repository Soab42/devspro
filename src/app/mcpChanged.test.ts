import { renderHook } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

type Handler = (event: { payload: { module: string } }) => void;
const handlers: Handler[] = [];
const unlisten = vi.fn();

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (_event: string, handler: Handler) => {
    handlers.push(handler);
    return unlisten;
  }),
}));

const { useMcpChanged, MCP_CHANGED_EVENT } = await import("./mcpChanged");
const { listen } = await import("@tauri-apps/api/event");

const emit = (module: string) => handlers.forEach((h) => h({ payload: { module } }));
const settle = () => new Promise((r) => setTimeout(r, 0));

describe("useMcpChanged", () => {
  beforeEach(() => {
    handlers.length = 0;
    unlisten.mockClear();
  });

  it("calls the handler only for its own module", async () => {
    const handler = vi.fn();
    renderHook(() => useMcpChanged("workers", handler));
    await settle();
    expect(listen).toHaveBeenCalledWith(MCP_CHANGED_EVENT, expect.any(Function));
    emit("docker");
    expect(handler).not.toHaveBeenCalled();
    emit("workers");
    expect(handler).toHaveBeenCalledTimes(1);
  });

  it("always calls the latest handler", async () => {
    const first = vi.fn();
    const second = vi.fn();
    const { rerender } = renderHook(({ h }) => useMcpChanged("workers", h), { initialProps: { h: first } });
    await settle();
    rerender({ h: second });
    emit("workers");
    expect(first).not.toHaveBeenCalled();
    expect(second).toHaveBeenCalledTimes(1);
  });

  it("stops listening on unmount, even if unmounted before listen resolved", async () => {
    const { unmount } = renderHook(() => useMcpChanged("workers", () => {}));
    unmount();
    await settle();
    expect(unlisten).toHaveBeenCalledTimes(1);
  });
});
