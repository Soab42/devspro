import { useEffect, useRef } from "react";
import { listen } from "@tauri-apps/api/event";

/** Matches `CHANGED_EVENT` in src-tauri/src/modules/mcp/mod.rs. */
export const MCP_CHANGED_EVENT = "mcp://changed";

/**
 * Calls `handler` whenever an AI agent changes something in `moduleId` through
 * MCP, so an open page can reload instead of showing what it loaded before the
 * agent acted. `moduleId` is the module's id in ModuleRegistry. Resolves to the
 * unlisten function, as Tauri's `listen` does.
 */
export const onMcpChanged = (moduleId: string, handler: () => void) =>
  listen<{ module: string }>(MCP_CHANGED_EVENT, (event) => {
    if (event.payload.module === moduleId) handler();
  });

/**
 * `onMcpChanged` for the life of a component. The latest `handler` is always
 * the one called, so passing an inline function or a resource's `refresh` is
 * fine. Without Tauri (tests, `npm run dev` in a browser) it does nothing.
 */
export function useMcpChanged(moduleId: string, handler: () => unknown) {
  const latest = useRef(handler);
  latest.current = handler;

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let gone = false;
    onMcpChanged(moduleId, () => void latest.current())
      .then((off) => (gone ? off() : (unlisten = off)))
      .catch(() => {});
    return () => {
      gone = true;
      unlisten?.();
    };
  }, [moduleId]);
}
