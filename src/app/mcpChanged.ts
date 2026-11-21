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
