import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { McpTier } from "../../app/mcp";

export type LockMode = "always" | "after_first_unlock" | "never";

/** Matches `settings::McpSettings` (snake_case, as saved). */
export interface McpSettings {
  enabled: boolean;
  port: number;
  lock_mode: LockMode;
  allow_secrets: boolean;
  /** SSH/SFTP tools may reach remote servers (each host can also opt out). */
  allow_remote_servers: boolean;
  /** Advanced: the app also serves MCP over HTTP at /mcp (off by default). */
  direct_http: boolean;
}

export interface McpStatus {
  settings: McpSettings;
  running: boolean;
  port: number | null;
  /** The user blocked agents (tray, or "Quit and block agents"). */
  paused: boolean;
}

/**
 * How an agent sees DevsPro's tools (matches `clients::ToolMode`): "grouped" is
 * about 16 tools, one per area, each with an `action`; "full" is every tool on
 * its own.
 */
export type ToolMode = "grouped" | "full";

export interface McpClient {
  id: string;
  name: string;
  /** null: every module except the optional ones. */
  modules: string[] | null;
  tiers: McpTier[];
  alwaysAllow: string[];
  toolMode: ToolMode;
  /** "Enforce DevsPro first" is on (see `enforce.rs`). */
  enforce: boolean;
  /** Which agent this is, from its name; null for a name of the user's own. */
  agent: ConnectAgent | null;
  createdAt: string;
  lastUsedAt: string | null;
  revokedAt: string | null;
}

export type ConnectAgent = "claude-code" | "codex" | "gemini-cli" | "cursor" | "claude-desktop";

export interface ConnectTarget {
  agent: ConnectAgent;
  label: string;
  /** "cli": the agent's own `mcp add`; "file": DevsPro edits its JSON config. */
  method: "cli" | "file";
  available: boolean;
  location: string | null;
  snippet: string;
}

/** An agent's direct-HTTP URL and token; the token is its whole access. */
export interface DirectHttpConfig {
  url: string;
  token: string;
}

export interface AuditEntry {
  id: number;
  at: string;
  clientId: string;
  tool: string;
  arguments: string;
  outcome: "ok" | "error" | "denied";
  message: string | null;
  durationMs: number;
}

/** Modules an agent gets only when named (matches `clients::OPTIONAL_MODULES`). */
export const OPTIONAL_MODULES = ["file-manager", "env-diff"];

/** What a newly paired agent may do (matches `Tier::DEFAULT_GRANT`). */
export const DEFAULT_TIERS: McpTier[] = ["read", "write", "destructive", "exec", "elevated"];

export const getStatus = () => invoke<McpStatus>("mcp_status");
export const saveSettings = (settings: McpSettings) => invoke<McpStatus>("mcp_settings_set", { settings });
export const setPaused = (paused: boolean) => invoke<void>("mcp_set_paused", { paused });

export const listClients = () => invoke<McpClient[]>("mcp_clients_list");
export const pairClient = (name: string, modules: string[] | null, tiers: McpTier[], toolMode: ToolMode) =>
  invoke<McpClient>("mcp_client_pair", { name, modules, tiers, toolMode });
export const updateClient = (id: string, modules: string[] | null, tiers: McpTier[]) =>
  invoke<McpClient>("mcp_client_update", { id, modules, tiers });
export const setToolMode = (id: string, mode: ToolMode) =>
  invoke<McpClient>("mcp_client_set_tool_mode", { id, mode });
/** Writes (or removes) DevsPro's rule, and Claude Code's guard hook, in the agent's own config. */
export const setEnforce = (id: string, enabled: boolean) =>
  invoke<McpClient>("mcp_client_set_enforce", { id, enabled });
export const revokeClient = (id: string) => invoke<void>("mcp_client_revoke", { id });
export const forgetAlwaysAllow = (id: string, tool: string | null) =>
  invoke<McpClient>("mcp_client_forget_always_allow", { id, tool });

export const connectTargets = (id: string) => invoke<ConnectTarget[]>("mcp_connect_targets", { id });
export const connectAgent = (id: string, agent: ConnectAgent) => invoke<string>("mcp_connect", { id, agent });

/** Only while unlocked and with direct HTTP on; fetch it on an explicit click. */
export const directHttpConfig = (id: string) => invoke<DirectHttpConfig>("mcp_direct_http_config", { id });

export const directHttpUrl = (port: number) => `http://127.0.0.1:${port}/mcp`;

/** The `claude mcp add` command for direct HTTP. */
export const claudeHttpCommand = ({ url, token }: DirectHttpConfig) =>
  `claude mcp add --transport http --scope user devspro ${url} --header "Authorization: Bearer ${token}"`;

export const recentActivity = (limit = 200) => invoke<AuditEntry[]>("mcp_audit_recent", { limit });

/** Pause/resume from the tray changes the status behind the page's back. */
export const onStatusChanged = (handler: () => void) => listen("mcp://status-changed", () => handler());
