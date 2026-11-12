import { useSyncExternalStore } from "react";

/**
 * Whether anyone can see this window. `document.hidden` alone can't tell: in
 * the Windows build the webview keeps reporting "visible" while the window is
 * minimised (measured), so every poll that checked it ran on at full speed in
 * the background — and kept remote sessions "in use" for the idle timeout.
 * The window's own state fills that in: minimised, or hidden to the tray.
 */

let windowHidden = false;
const listeners = new Set<() => void>();

function emit() {
  for (const listener of listeners) listener();
}

/** True while the window is minimised, hidden to the tray, or otherwise out of sight. */
export function appHidden(): boolean {
  return windowHidden || document.visibilityState === "hidden";
}

/** The opposite of `appHidden`, as React state: polling hooks pass it as `enabled`. */
export function useAppVisible(): boolean {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    () => !appHidden(),
  );
}

document.addEventListener("visibilitychange", emit);

// Minimising and restoring both resize the window; hiding to the tray and
// coming back move focus. Either way the window is asked what it is now.
void (async () => {
  try {
    const { getCurrentWindow } = await import("@tauri-apps/api/window");
    const win = getCurrentWindow();
    const recheck = async () => {
      const [minimized, visible] = await Promise.all([win.isMinimized(), win.isVisible()]);
      const hidden = minimized || !visible;
      if (hidden !== windowHidden) {
        windowHidden = hidden;
        emit();
      }
    };
    await win.onResized(() => void recheck().catch(() => undefined));
    await win.onFocusChanged(() => void recheck().catch(() => undefined));
    await recheck();
  } catch {
    /* no backend (plain `vite` dev, tests): document.hidden is all there is */
  }
})();
