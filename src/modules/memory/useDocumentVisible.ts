import { useAppVisible } from "../../app/appVisibility";

/**
 * False while the window is minimised, hidden to the tray or behind another
 * workspace. Polling hooks pass it as `enabled` so a page nobody can see costs
 * nothing. `document.hidden` alone misses a minimised window on Windows; see
 * `app/appVisibility`.
 */
export function useDocumentVisible(): boolean {
  return useAppVisible();
}
