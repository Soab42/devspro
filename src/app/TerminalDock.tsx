import { Tooltip } from "../ui";
import { PointerEvent as ReactPointerEvent, Suspense, lazy, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Button, IconButton, Menu, Spinner } from "../ui";
import type { MenuItem } from "../ui";
import { ChevronDown, OctagonX, PanelRightClose, Plus, RotateCw, SquareTerminal, X } from "../ui/icons";
import type { PtyCommand } from "../ui/Terminal";
import { type ShellList, TERMINAL_KEYS, getSetting, programName, setSetting, terminalShells } from "../modules/settings/api";
import { clampDock } from "./terminalDockState";
import "./TerminalDock.css";

// xterm is a few hundred kB; it loads the first time the dock opens.
const Terminal = lazy(() => import("../ui/Terminal"));

export interface TerminalDockProps {
  open: boolean;
  width: number;
  onWidthChange: (width: number) => void;
  /** Hide the panel. The shells keep running. */
  onClose: () => void;
  /** Narrow window: cover the module instead of sitting beside it. */
  overlay?: boolean;
}

const CWD_POLL_MS = 3000;

/** One shell in the dock: its own tab, PTY and screen. */
export interface DockTab {
  id: string;
  /** A shell id from the + menu; null for the default shell from Settings. */
  shell: string | null;
  /** The shell's name when the tab opened; null until the shell list has loaded. */
  base: string | null;
  exited: boolean;
  error: string | null;
  cwd: string | null;
}

function newSessionId(): string {
  return `dock-${crypto.randomUUID()}`;
}

/** Each tab's shell name, numbered when several share one: "pwsh", "pwsh (2)". */
export function tabLabels(names: string[]): string[] {
  const seen = new Map<string, number>();
  return names.map((name) => {
    const n = (seen.get(name) ?? 0) + 1;
    seen.set(name, n);
    return n === 1 ? name : `${name} (${n})`;
  });
}

/** What the default shell is called: the one chosen in Settings, else the system default's program. */
export function defaultShellLabel(list: ShellList | null, saved: string | null): string {
  const chosen = saved ? list?.shells.find((s) => s.id === saved) : undefined;
  if (chosen) return chosen.label;
  if (saved === "custom") return "Custom shell";
  // The system default is usually one of the detected shells: use its name.
  const same = list?.shells.find((s) => s.program.toLowerCase() === list.default_program.toLowerCase());
  if (same) return same.label;
  if (list?.default_program) return programName(list.default_program).replace(/\.exe$/i, "");
  return "Terminal";
}

/**
 * Local shells docked on the right edge of the main window, one per tab.
 *
 * Close HIDES the panel: the terminals stay mounted, so every shell, its
 * scrollback and any running command survive, and reopening shows them as
 * they were. A tab's × ends that shell; "End all sessions" ends every one and
 * hides the dock, and the next open starts fresh. + opens another default
 * shell (Settings → Terminal), and the menu beside it any other installed
 * one. Nothing is spawned until the dock is first opened.
 */
export function TerminalDock({ open, width, onWidthChange, onClose, overlay = false }: TerminalDockProps) {
  const [tabs, setTabs] = useState<DockTab[]>([]);
  const [activeId, setActiveId] = useState<string | null>(null);
  const [shells, setShells] = useState<ShellList | null>(null);
  const [savedShell, setSavedShell] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const widthRef = useRef(width);
  widthRef.current = width;

  const active = tabs.find((t) => t.id === activeId) ?? null;

  // The tab in front is always in sight, however many are open.
  const tabStrip = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const tab = tabStrip.current?.querySelector<HTMLElement>(".terminal-dock-tab-active");
    // Feature-checked: jsdom (the tests) has no scrollIntoView.
    if (typeof tab?.scrollIntoView === "function") tab.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [activeId, tabs.length, width]);
  const labels = tabLabels(tabs.map((t) => t.base ?? defaultShellLabel(shells, savedShell)));

  function patch(id: string, change: Partial<DockTab>) {
    setTabs((prev) => prev.map((t) => (t.id === id ? { ...t, ...change } : t)));
  }

  /** `onlyIfNone`: start the first shell, unless one already is (an effect may run twice). */
  function addTab(shell: string | null, onlyIfNone = false) {
    const base = shell !== null ? (shells?.shells.find((s) => s.id === shell)?.label ?? shell) : shells ? defaultShellLabel(shells, savedShell) : null;
    const tab: DockTab = { id: newSessionId(), shell, base, exited: false, error: null, cwd: null };
    setTabs((prev) => (onlyIfNone && prev.length > 0 ? prev : [...prev, tab]));
    setActiveId((current) => (onlyIfNone && current !== null ? current : tab.id));
  }

  // What the shells are called, for the tab labels and the + menu. Read on
  // every open, so a shell installed or chosen in Settings meanwhile shows up.
  useEffect(() => {
    if (!open) return;
    terminalShells()
      .then(setShells)
      .catch(() => undefined);
    getSetting(TERMINAL_KEYS.shell)
      .then((v) => setSavedShell(v || null))
      .catch(() => undefined);
  }, [open]);

  // First open, and the first open after every session ended, starts a shell.
  useEffect(() => {
    if (open && tabs.length === 0) addTab(null, true);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, tabs.length]);

  // The active shell's own directory, while someone can see it. OSC 7 (onCwd)
  // is faster where the shell emits it; this covers the ones that don't.
  const activeLive = active && !active.exited ? active.id : null;
  useEffect(() => {
    if (!open || !activeLive) return;
    let cancelled = false;
    const poll = () =>
      invoke<string | null>("pty_cwd", { id: activeLive })
        .then((path) => {
          if (!cancelled && path) patch(activeLive, { cwd: path });
        })
        .catch(() => undefined);
    const timer = window.setInterval(poll, CWD_POLL_MS);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [open, activeLive]);

  // Remembered for Settings → Terminal → Start folder → Last used.
  const lastSaved = useRef<string | null>(null);
  const activeCwd = active?.cwd ?? null;
  useEffect(() => {
    if (!activeCwd || activeCwd === lastSaved.current) return;
    lastSaved.current = activeCwd;
    setSetting(TERMINAL_KEYS.lastDir, activeCwd).catch(() => undefined);
  }, [activeCwd]);

  function restart() {
    if (!active) return;
    const id = newSessionId();
    setTabs((prev) => prev.map((t) => (t.id === active.id ? { ...t, id, exited: false, error: null, cwd: null } : t)));
    setActiveId(id);
  }

  function closeTab(id: string) {
    const index = tabs.findIndex((t) => t.id === id);
    const remaining = tabs.filter((t) => t.id !== id);
    setTabs(remaining);
    if (remaining.length === 0) {
      setActiveId(null);
      onClose();
    } else if (activeId === id) {
      setActiveId(remaining[Math.max(0, index - 1)].id);
    }
  }

  function endAll() {
    setTabs([]);
    setActiveId(null);
    onClose();
  }

  function startDrag(e: ReactPointerEvent<HTMLDivElement>) {
    if (e.button !== 0) return;
    e.preventDefault();
    const handle = e.currentTarget;
    const origin = e.clientX;
    const start = widthRef.current;
    handle.setPointerCapture(e.pointerId);
    setDragging(true);
    // The dock is on the right, so dragging left makes it wider.
    const move = (ev: PointerEvent) => onWidthChange(clampDock(start + origin - ev.clientX, window.innerWidth));
    const stop = () => {
      setDragging(false);
      handle.removeEventListener("pointermove", move);
      handle.removeEventListener("pointerup", stop);
      handle.removeEventListener("pointercancel", stop);
    };
    handle.addEventListener("pointermove", move);
    handle.addEventListener("pointerup", stop);
    handle.addEventListener("pointercancel", stop);
  }

  // The default shell is listed first, so it isn't listed again under its own name.
  const defaultProgram = shells?.default_program.toLowerCase();
  const isDefault = (s: { id: string; program: string }) =>
    savedShell ? s.id === savedShell : s.program.toLowerCase() === defaultProgram;
  const shellMenu: MenuItem[] = [
    {
      key: "default",
      label: `${defaultShellLabel(shells, savedShell)} (default)`,
      icon: SquareTerminal,
      onClick: () => addTab(null),
    },
    ...(shells?.shells ?? [])
      .filter((s) => !isDefault(s))
      .map((s) => ({ key: s.id, label: s.label, onClick: () => addTab(s.id) })),
  ];

  const classes = ["terminal-dock", !open && "terminal-dock-hidden", overlay && "terminal-dock-overlay"]
    .filter(Boolean)
    .join(" ");

  return (
    <aside
      className={classes}
      aria-label="Terminal"
      aria-hidden={!open}
      style={overlay ? undefined : { width: clampDock(width, window.innerWidth) }}
    >
      <div
        className={`terminal-dock-handle${dragging ? " terminal-dock-handle-dragging" : ""}`}
        role="separator"
        aria-orientation="vertical"
        aria-label="Resize terminal"
        onPointerDown={startDrag}
      />
      <div className="terminal-dock-header">
        <div
          ref={tabStrip}
          className="terminal-dock-tabs"
          role="tablist"
          aria-label="Terminals"
          // A mouse wheel scrolls the strip sideways, the way tab strips do.
          onWheel={(e) => {
            if (e.deltaY !== 0 && e.currentTarget.scrollWidth > e.currentTarget.clientWidth) {
              e.currentTarget.scrollLeft += e.deltaY;
            }
          }}
        >
          {tabs.map((t, i) => {
            const selected = t.id === activeId;
            const label = labels[i];
            return (
              <div
                key={t.id}
                className={`terminal-dock-tab${selected ? " terminal-dock-tab-active" : ""}${t.exited ? " terminal-dock-tab-exited" : ""}`}
              >
                <Tooltip content={[label, t.cwd, t.exited ? "exited" : null].filter(Boolean).join(" · ")}>
                  <button
                    type="button"
                    role="tab"
                    aria-selected={selected}
                    className="terminal-dock-tab-name"
                    onClick={() => setActiveId(t.id)}
                    onAuxClick={(e) => {
                      if (e.button === 1) closeTab(t.id);
                    }}
                  >
                    {label}
                  </button>
                </Tooltip>
                <IconButton icon={X} label={`Close ${label}`} size="sm" variant="ghost" onClick={() => closeTab(t.id)} />
              </div>
            );
          })}
        </div>
        <div className="terminal-dock-new">
          <IconButton icon={Plus} label="New terminal" size="sm" onClick={() => addTab(null)} />
          <Menu items={shellMenu} label="New terminal with…" icon={ChevronDown} size="sm" />
        </div>
        <div className="terminal-dock-actions">
          <IconButton icon={RotateCw} label="Restart shell" size="sm" disabled={!active} onClick={restart} />
          <IconButton icon={OctagonX} label="End all sessions" tooltip="End every shell in the side terminal and hide it" size="sm" onClick={endAll} />
          <IconButton icon={PanelRightClose} label="Hide terminal" size="sm" onClick={onClose} />
        </div>
      </div>
      {active?.cwd && (
        <div className="terminal-dock-cwd" title={active.cwd}>
          {active.cwd}
        </div>
      )}
      <div className="terminal-dock-body">
        {tabs.map((t) => {
          const selected = t.id === activeId;
          const command: PtyCommand = t.shell === null ? "local" : { shell: t.shell };
          return (
            <div key={t.id} className={`terminal-dock-pane${selected ? "" : " terminal-dock-pane-hidden"}`}>
              <Suspense fallback={<Spinner size="md" />}>
                <Terminal
                  id={t.id}
                  command={command}
                  active={open && selected}
                  focused={selected}
                  onExit={() => patch(t.id, { exited: true })}
                  onError={(message) => patch(t.id, { error: message })}
                  onCwd={(path) => patch(t.id, { cwd: path })}
                />
              </Suspense>
              {(t.exited || t.error) && (
                <div className="terminal-dock-exited" role="status">
                  <span>{t.error ?? "The shell exited."}</span>
                  <Button size="sm" onClick={restart}>
                    Restart
                  </Button>
                </div>
              )}
            </div>
          );
        })}
      </div>
    </aside>
  );
}
