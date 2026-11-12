import { describe, expect, it, vi } from "vitest";
import { act, renderHook, waitFor } from "@testing-library/react";

const win = vi.hoisted(() => ({
  minimized: false,
  visible: true,
  onResized: null as null | (() => void),
  onFocus: null as null | (() => void),
}));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    isMinimized: async () => win.minimized,
    isVisible: async () => win.visible,
    onResized: async (cb: () => void) => {
      win.onResized = cb;
      return () => {};
    },
    onFocusChanged: async (cb: () => void) => {
      win.onFocus = cb;
      return () => {};
    },
  }),
}));

import { appHidden, useAppVisible } from "./appVisibility";

describe("appVisibility", () => {
  it("counts a minimised window as hidden, though the webview says visible", async () => {
    const { result } = renderHook(() => useAppVisible());
    await waitFor(() => expect(win.onResized).not.toBeNull());
    expect(document.visibilityState).toBe("visible");
    expect(appHidden()).toBe(false);

    win.minimized = true;
    await act(async () => win.onResized?.());
    await waitFor(() => expect(result.current).toBe(false));
    expect(appHidden()).toBe(true);

    win.minimized = false;
    await act(async () => win.onResized?.());
    await waitFor(() => expect(result.current).toBe(true));
  });

  it("counts a window hidden to the tray as hidden", async () => {
    await waitFor(() => expect(win.onFocus).not.toBeNull());
    win.visible = false;
    await act(async () => win.onFocus?.());
    await waitFor(() => expect(appHidden()).toBe(true));
    win.visible = true;
    await act(async () => win.onFocus?.());
    await waitFor(() => expect(appHidden()).toBe(false));
  });
});
