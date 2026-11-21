import { useCallback, useEffect, useState } from "react";
import { Badge, Button, Callout, CodeBlock, Modal, ModalFooter, Stack } from "../ui";
import { Bot, Power } from "../ui/icons";
import {
  answerApproval,
  approvalsPending,
  onApprovalsChanged,
  onConfirmQuit,
  quitDevsPro,
  TIER_LABEL,
  type ApprovalAnswer,
  type ApprovalRequest,
} from "./mcp";

/** Subscribes for the life of the component; does nothing without Tauri. */
function useTauriEvent(subscribe: (handler: () => void) => Promise<() => void>, handler: () => void) {
  useEffect(() => {
    let off: (() => void) | undefined;
    let gone = false;
    subscribe(handler)
      .then((unlisten) => (gone ? unlisten() : (off = unlisten)))
      .catch(() => {});
    return () => {
      gone = true;
      off?.();
    };
  }, [subscribe, handler]);
}

function secondsLeft(expiresAt: string, now: number): number {
  return Math.max(0, Math.round((Date.parse(expiresAt) - now) / 1000));
}

function argumentsText(args: unknown): string {
  if (args === null || args === undefined) return "(none)";
  if (typeof args === "object" && Object.keys(args as object).length === 0) return "(none)";
  return JSON.stringify(args, null, 2);
}

/**
 * The main window's part in MCP: asks the user to allow or deny an AI
 * agent's destructive, command-running or administrator tool calls (one at a
 * time, oldest first), and asks how to quit while agents are using DevsPro.
 * Mounted in the main window only.
 */
export function McpApprovals() {
  const [pending, setPending] = useState<ApprovalRequest[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [now, setNow] = useState(() => Date.now());
  const [askQuit, setAskQuit] = useState(false);

  const load = useCallback(() => {
    approvalsPending()
      .then((list) => setPending(Array.isArray(list) ? list : []))
      .catch(() => setPending([]));
  }, []);

  useEffect(load, [load]);
  useTauriEvent(onApprovalsChanged, load);
  const showQuit = useCallback(() => setAskQuit(true), []);
  useTauriEvent(onConfirmQuit, showQuit);

  const current = pending[0];
  useEffect(() => {
    if (!current) return;
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [current]);

  async function answer(choice: ApprovalAnswer) {
    if (!current) return;
    setBusy(true);
    setError(null);
    try {
      await answerApproval(current.id, choice);
    } catch (e) {
      // Usually: it timed out a moment ago. The list reloads either way.
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
      load();
    }
  }

  async function quit(blockAgents: boolean) {
    setBusy(true);
    try {
      await quitDevsPro(blockAgents);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
      setBusy(false);
    }
  }

  return (
    <>
      {current && (
        <Modal
          title={`Allow ${current.clientName} to ${current.title.toLowerCase()}?`}
          description={`An AI agent connected through MCP wants to use DevsPro's ${current.module} module.`}
          icon={Bot}
          tone={current.tier === "read" || current.tier === "write" ? "default" : "danger"}
          onClose={() => void answer("deny")}
          footer={
            <ModalFooter
              hint={`Denied automatically in ${secondsLeft(current.expiresAt, now)} s${
                pending.length > 1 ? ` · ${pending.length - 1} more waiting` : ""
              }`}
            >
              <Button onClick={() => void answer("deny")} disabled={busy}>
                Deny
              </Button>
              <Button
                onClick={() => void answer("always_allow")}
                disabled={busy}
                tooltip={`Don't ask again when ${current.clientName} uses ${current.tool}. You can undo this on the MCP Server page.`}
              >
                Always allow
              </Button>
              <Button variant="primary" onClick={() => void answer("allow_once")} loading={busy}>
                Allow once
              </Button>
            </ModalFooter>
          }
        >
          <Stack gap={4}>
            <Stack direction="row" gap={2} wrap>
              <Badge tone="warning">{TIER_LABEL[current.tier]}</Badge>
              <Badge mono>{current.tool}</Badge>
            </Stack>
            <p>{current.description}</p>
            <CodeBlock maxHeight="16rem" wrap>
              {argumentsText(current.arguments)}
            </CodeBlock>
            {error && <Callout tone="danger">{error}</Callout>}
          </Stack>
        </Modal>
      )}

      {askQuit && !current && (
        <Modal
          title="Quit DevsPro?"
          description="An AI agent has been using DevsPro. Quitting stops what DevsPro runs (on Windows, the web server it started), and the agent's tools stop working."
          icon={Power}
          onClose={() => setAskQuit(false)}
          footer={
            <ModalFooter>
              <Button onClick={() => setAskQuit(false)} disabled={busy}>
                Cancel
              </Button>
              <Button
                onClick={() => void quit(true)}
                disabled={busy}
                tooltip="Agents can't start DevsPro again until you open it yourself."
              >
                Quit and block agents
              </Button>
              <Button variant="primary" onClick={() => void quit(false)} loading={busy}>
                Quit
              </Button>
            </ModalFooter>
          }
        >
          <p>
            With <strong>Quit</strong>, an agent that needs DevsPro again starts it in the background. With{" "}
            <strong>Quit and block agents</strong>, it stays closed until you open it.
          </p>
          {error && <Callout tone="danger">{error}</Callout>}
        </Modal>
      )}
    </>
  );
}
