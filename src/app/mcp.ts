import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

/** Matches `registry::Tier` in src-tauri/src/modules/mcp/registry.rs. */
export type McpTier = "read" | "write" | "destructive" | "exec" | "elevated" | "secret";

/** A tool call an AI agent is waiting on the user to allow. */
export interface ApprovalRequest {
  id: string;
  clientId: string;
  clientName: string;
  tool: string;
  title: string;
  description: string;
  module: string;
  tier: McpTier;
  /** Credential-looking fields already replaced with "***". */
  arguments: unknown;
  /** RFC 3339: denied at this moment if unanswered. */
  expiresAt: string;
}

export type ApprovalAnswer = "allow_once" | "always_allow" | "deny";

export const APPROVALS_CHANGED_EVENT = "mcp://approvals-changed";
export const CONFIRM_QUIT_EVENT = "mcp://confirm-quit";

export const TIER_LABEL: Record<McpTier, string> = {
  read: "Reads only",
  write: "Makes a change",
  destructive: "Deletes or overwrites",
  exec: "Runs a command of its own",
  elevated: "Needs administrator rights",
  secret: "Reveals a password",
};

export const approvalsPending = () => invoke<ApprovalRequest[]>("mcp_approvals_pending");
export const approvalsCount = () => invoke<number>("mcp_approvals_count");
export const answerApproval = (id: string, answer: ApprovalAnswer) =>
  invoke<void>("mcp_approval_answer", { id, answer });
export const quitDevsPro = (blockAgents: boolean) => invoke<void>("mcp_quit", { blockAgents });

/** Resolves to the unlisten function; rejects without Tauri. */
export const onApprovalsChanged = (handler: () => void) => listen(APPROVALS_CHANGED_EVENT, () => handler());
export const onConfirmQuit = (handler: () => void) => listen(CONFIRM_QUIT_EVENT, () => handler());
