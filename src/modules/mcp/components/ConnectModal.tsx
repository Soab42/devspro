import { useState } from "react";
import { Badge, Button, Callout, CodeBlock, Modal, ModalFooter, Section, Stack, useResource } from "../../../ui";
import { Plug } from "../../../ui/icons";
import { connectAgent, connectTargets, type ConnectAgent, type McpClient } from "../api";

/**
 * Adds DevsPro to an agent's configuration as this client: through the
 * agent's own `mcp add` where it has one, or by setting `mcpServers.devspro`
 * in its JSON config. Each agent also shows the command or JSON to do it by
 * hand.
 */
export function ConnectModal({ client, onClose }: { client: McpClient; onClose: () => void }) {
  const targets = useResource(() => connectTargets(client.id));
  const [busy, setBusy] = useState<ConnectAgent | null>(null);
  const [results, setResults] = useState<Partial<Record<ConnectAgent, { ok: boolean; text: string }>>>({});

  async function connect(agent: ConnectAgent) {
    setBusy(agent);
    try {
      const text = await connectAgent(client.id, agent);
      setResults((r) => ({ ...r, [agent]: { ok: true, text } }));
    } catch (e) {
      setResults((r) => ({ ...r, [agent]: { ok: false, text: e instanceof Error ? e.message : String(e) } }));
    } finally {
      setBusy(null);
    }
  }

  return (
    <Modal
      title={`Connect ${client.name}`}
      description="Agents start DevsPro's MCP server themselves, and DevsPro starts in the background when one of its tools is called. Restart the agent's session afterwards."
      icon={Plug}
      size="lg"
      onClose={onClose}
      footer={
        <ModalFooter>
          <Button variant="primary" onClick={onClose}>
            Done
          </Button>
        </ModalFooter>
      }
    >
      <Stack gap={5}>
        {targets.error && <Callout tone="danger">{targets.error}</Callout>}
        {(targets.data ?? []).map((t) => {
          const result = results[t.agent];
          return (
            <Section
              key={t.agent}
              title={t.label}
              meta={
                t.available ? (
                  <Badge tone="success">{t.method === "cli" ? "installed" : "found"}</Badge>
                ) : (
                  <Badge>{t.method === "cli" ? "not installed" : "not found"}</Badge>
                )
              }
              actions={
                <Button
                  size="sm"
                  icon={Plug}
                  loading={busy === t.agent}
                  disabled={!t.available || (busy !== null && busy !== t.agent)}
                  onClick={() => void connect(t.agent)}
                  tooltip={
                    t.method === "cli"
                      ? `Runs ${t.label}'s own "mcp add" for every project.`
                      : `Sets mcpServers.devspro in ${t.location ?? "its config"}, keeping everything else (a backup is saved next to it).`
                  }
                >
                  Connect
                </Button>
              }
            >
              <Stack gap={3}>
                {result && (
                  <Callout tone={result.ok ? "success" : "danger"}>{result.text}</Callout>
                )}
                <p className="field-hint">
                  {t.method === "cli" ? "Or run this yourself:" : `Or add this to ${t.location ?? "its config file"}:`}
                </p>
                <CodeBlock wrap>{t.snippet}</CodeBlock>
              </Stack>
            </Section>
          );
        })}
      </Stack>
    </Modal>
  );
}
