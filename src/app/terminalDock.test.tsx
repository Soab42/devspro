import { beforeEach, describe, expect, it, vi } from "vitest";
import { StrictMode, useState } from "react";
import { act, fireEvent, render, renderHook, screen } from "@testing-library/react";
import {
  DOCK_DEFAULT,
  DOCK_MIN,
  DOCK_OPEN_KEY,
  DOCK_WIDTH_KEY,
  clampDock,
  dockMax,
  isDockShortcut,
  useTerminalDock,
} from "./terminalDockState";

const invoke = vi.fn(async (_cmd: string, _args?: unknown): Promise<unknown> => null);
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (cmd: string, args?: unknown) => invoke(cmd, args),
}));

let exitDock: (() => void) | null = null;
vi.mock("../ui/Terminal", () => ({
  default: ({ id, active, command, onExit }: { id: string; active?: boolean; command: unknown; onExit?: () => void }) => {
    if (active) exitDock = () => onExit?.();
    return <div data-testid="terminal" data-id={id} data-active={String(active)} data-command={JSON.stringify(command)} />;
  },
}));

import { TerminalDock, defaultShellLabel, tabLabels } from "./TerminalDock";

describe("clampDock", () => {
  it("keeps the width between the minimum and 70% of the window", () => {
    expect(clampDock(100, 1400)).toBe(DOCK_MIN);
    expect(clampDock(600, 1400)).toBe(600);
    expect(clampDock(5000, 1400)).toBe(980);
    expect(dockMax(1400)).toBe(980);
  });

  it("never lets a tiny window push the maximum below the minimum", () => {
    expect(clampDock(500, 300)).toBe(DOCK_MIN);
  });

  it("falls back to the default for nonsense", () => {
    expect(clampDock(Number.NaN, 1400)).toBe(DOCK_DEFAULT);
  });
});

describe("isDockShortcut", () => {
  it("is Ctrl or Cmd with the backtick and nothing else", () => {
    expect(isDockShortcut({ key: "`", ctrlKey: true })).toBe(true);
    expect(isDockShortcut({ key: "`", ctrlKey: false, metaKey: true })).toBe(true);
    expect(isDockShortcut({ key: "`", ctrlKey: false })).toBe(false);
    expect(isDockShortcut({ key: "`", ctrlKey: true, shiftKey: true })).toBe(false);
    expect(isDockShortcut({ key: "k", ctrlKey: true })).toBe(false);
  });
});

describe("useTerminalDock", () => {
  beforeEach(() => {
    localStorage.clear();
    window.innerWidth = 1400;
  });

  it("starts closed at the default width", () => {
    const { result } = renderHook(() => useTerminalDock());
    expect(result.current.open).toBe(false);
    expect(result.current.width).toBe(DOCK_DEFAULT);
  });

  it("remembers open and width", () => {
    const first = renderHook(() => useTerminalDock());
    act(() => first.result.current.setOpen(true));
    act(() => first.result.current.setWidth(5000));
    expect(localStorage.getItem(DOCK_OPEN_KEY)).toBe("1");
    expect(localStorage.getItem(DOCK_WIDTH_KEY)).toBe("980");
    first.unmount();

    const second = renderHook(() => useTerminalDock());
    expect(second.result.current.open).toBe(true);
    expect(second.result.current.width).toBe(980);
  });

  it("toggles with Ctrl+` even from inside a focused field", () => {
    const { result } = renderHook(() => useTerminalDock());
    const field = document.createElement("textarea");
    document.body.appendChild(field);
    act(() => {
      fireEvent.keyDown(field, { key: "`", ctrlKey: true });
    });
    expect(result.current.open).toBe(true);
    act(() => {
      fireEvent.keyDown(field, { key: "`", ctrlKey: true });
    });
    expect(result.current.open).toBe(false);
    field.remove();
  });
});

describe("TerminalDock", () => {
  beforeEach(() => {
    invoke.mockClear();
    window.innerWidth = 1400;
  });

  function dock(open: boolean, onClose = vi.fn()) {
    return <TerminalDock open={open} width={480} onWidthChange={vi.fn()} onClose={onClose} />;
  }

  it("spawns no shell until first opened", async () => {
    render(dock(false));
    expect(screen.queryByTestId("terminal")).toBeNull();
  });

  it("keeps the same session mounted when hidden and shown again", async () => {
    const view = render(dock(true));
    const first = (await screen.findByTestId("terminal")).getAttribute("data-id");
    view.rerender(dock(false));
    expect(screen.getByTestId("terminal").getAttribute("data-active")).toBe("false");
    view.rerender(dock(true));
    expect(screen.getByTestId("terminal").getAttribute("data-id")).toBe(first);
  });

  it("restarts with a new session id after the shell exits", async () => {
    render(dock(true));
    const first = (await screen.findByTestId("terminal")).getAttribute("data-id");
    act(() => exitDock?.());
    fireEvent.click(screen.getByRole("button", { name: "Restart" }));
    expect(screen.getByTestId("terminal").getAttribute("data-id")).not.toBe(first);
    expect(screen.queryByRole("button", { name: "Restart" })).toBeNull();
  });

  it("ends the session and hides, then starts fresh on the next open", async () => {
    let setOpen: (open: boolean) => void = () => undefined;
    function Harness() {
      const [open, set] = useState(true);
      setOpen = set;
      return <TerminalDock open={open} width={480} onWidthChange={vi.fn()} onClose={() => set(false)} />;
    }
    render(<Harness />);
    const first = (await screen.findByTestId("terminal")).getAttribute("data-id");
    fireEvent.click(screen.getByRole("button", { name: "End all sessions" }));
    expect(screen.queryByTestId("terminal")).toBeNull();
    act(() => setOpen(true));
    const next = (await screen.findByTestId("terminal")).getAttribute("data-id");
    expect(next).not.toBe(first);
  });

  it("hides without ending when closed", async () => {
    const onClose = vi.fn();
    render(dock(true, onClose));
    await screen.findByTestId("terminal");
    fireEvent.click(screen.getByRole("button", { name: "Hide terminal" }));
    expect(onClose).toHaveBeenCalled();
    expect(screen.getByTestId("terminal")).toBeDefined();
  });

  it("starts exactly one shell on first open, even under StrictMode's double effects", async () => {
    render(<StrictMode>{dock(true)}</StrictMode>);
    await screen.findByTestId("terminal");
    expect(screen.getAllByTestId("terminal")).toHaveLength(1);
    expect(screen.getAllByRole("tab")).toHaveLength(1);
  });

  it("opens more shells in tabs, keeps them all mounted, and shows only the active one", async () => {
    render(dock(true));
    const first = (await screen.findByTestId("terminal")).getAttribute("data-id");
    fireEvent.click(screen.getByRole("button", { name: "New terminal" }));
    const terminals = screen.getAllByTestId("terminal");
    expect(terminals).toHaveLength(2);
    expect(terminals.map((t) => t.getAttribute("data-active"))).toEqual(["false", "true"]);
    expect(terminals[1].getAttribute("data-command")).toBe('"local"');

    // Back to the first tab: the same session, now in front.
    const tabs = screen.getAllByRole("tab");
    expect(tabs.map((t) => t.textContent)).toEqual(["Terminal", "Terminal (2)"]);
    fireEvent.click(tabs[0]);
    expect(screen.getAllByTestId("terminal")[0].getAttribute("data-id")).toBe(first);
    expect(screen.getAllByTestId("terminal")[0].getAttribute("data-active")).toBe("true");
  });

  it("closing a tab hands over to its neighbour, and closing the last one hides the dock", async () => {
    const onClose = vi.fn();
    function Harness() {
      const [open, set] = useState(true);
      return (
        <TerminalDock
          open={open}
          width={480}
          onWidthChange={vi.fn()}
          onClose={() => {
            onClose();
            set(false);
          }}
        />
      );
    }
    render(<Harness />);
    await screen.findByTestId("terminal");
    fireEvent.click(screen.getByRole("button", { name: "New terminal" }));
    fireEvent.click(screen.getByRole("button", { name: "Close Terminal (2)" }));
    expect(screen.getAllByTestId("terminal")).toHaveLength(1);
    expect(screen.getByTestId("terminal").getAttribute("data-active")).toBe("true");
    expect(onClose).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Close Terminal" }));
    expect(screen.queryByTestId("terminal")).toBeNull();
    expect(onClose).toHaveBeenCalled();
  });

  it("starts a shell picked from the menu by its id", async () => {
    invoke.mockImplementation(async (cmd: string) =>
      cmd === "terminal_shells"
        ? {
            shells: [
              { id: "pwsh", label: "PowerShell 7", program: "pwsh.exe", args: ["-NoLogo"] },
              { id: "git-bash", label: "Git Bash", program: "bash.exe", args: ["--login", "-i"] },
            ],
            default_program: "C:\\Program Files\\PowerShell\\7\\pwsh.exe",
            default_args: ["-NoLogo"],
          }
        : null,
    );
    render(dock(true));
    await screen.findByTestId("terminal");
    await screen.findByRole("tab", { name: "pwsh" });
    fireEvent.click(screen.getByRole("button", { name: "New terminal with…" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Git Bash" }));
    const terminals = screen.getAllByTestId("terminal");
    expect(terminals[1].getAttribute("data-command")).toBe('{"shell":"git-bash"}');
    expect(screen.getAllByRole("tab").map((t) => t.textContent)).toEqual(["pwsh", "Git Bash"]);
    invoke.mockImplementation(async () => null);
  });
});

describe("dock tab labels", () => {
  it("numbers shells that share a name", () => {
    expect(tabLabels(["pwsh", "cmd", "pwsh", "pwsh"])).toEqual(["pwsh", "cmd", "pwsh (2)", "pwsh (3)"]);
  });

  it("names the default shell after the Settings choice, else the system program", () => {
    const list = {
      shells: [{ id: "cmd", label: "Command Prompt", program: "cmd.exe", args: [] }],
      default_program: "C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe",
      default_args: [],
    };
    expect(defaultShellLabel(list, "cmd")).toBe("Command Prompt");
    expect(defaultShellLabel(list, null)).toBe("powershell");
    expect(defaultShellLabel(list, "custom")).toBe("Custom shell");
    expect(defaultShellLabel(null, null)).toBe("Terminal");
  });
});
