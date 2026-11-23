import { useState } from "react";
import { Badge, Button, Callout, CodeBlock, Modal, ModalFooter, Section, Stack, useResource } from "../../../ui";
import { Eye, EyeOff, Plug } from "../../../ui/icons";
import {
  claudeHttpCommand,
  connectAgent,
  connectTargets,
  directHttpConfig,
  type ConnectAgent,
  type DirectHttpConfig,
  type McpClient,
} from "../api";

/**
 * Adds DevsPro to an agent's configuration as this client: through the
 * agent's own `mcp add` where it has one, or by setting `mcpServers.devspro`
 * in its JSON config. Each agent also shows the command or JSON to do it by
 * hand. With direct HTTP on, it can also reveal the URL and token for
 * clients that can't start a program.
 */
export function ConnectModal({
  client,
  directHttp = false,
  onClose,
}: {
  client: McpClient;
  directHttp?: boolean;
  onClose: () => void;
}) {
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
        {directHttp && <DirectHttpSection client={client} />}
      </Stack>
    </Modal>
  );
}

/**
 * The agent's direct-HTTP URL and token. The token is the agent's whole
 * access, so it is fetched and shown only when the user asks, and dropped
 * again when they hide it.
 */
function DirectHttpSection({ client }: { client: McpClient }) {
  const [config, setConfig] = useState<DirectHttpConfig | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  async function reveal() {
    setLoading(true);
    setError(null);
    try {
      setConfig(await directHttpConfig(client.id));
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setLoading(false);
    }
  }

  return (
    <Section
      title="Over HTTP (Advanced)"
      meta={<Badge tone="warning">direct HTTP</Badge>}
      actions={
        config ? (
          <Button size="sm" icon={EyeOff} onClick={() => setConfig(null)}>
            Hide
          </Button>
        ) : (
          <Button size="sm" icon={Eye} loading={loading} onClick={() => void reveal()}>
            Show URL and token
          </Button>
        )
      }
    >
      <Stack gap={3}>
        <Callout tone="warning">
          For clients that can't start a program. The token grants everything {client.name} may do: don't share
          it or commit it. DevsPro must be running for it to work.
        </Callout>
        {error && <Callout tone="danger">{error}</Callout>}
        {config && (
          <>
            <p className="field-hint">Claude Code:</p>
            <CodeBlock wrap>{claudeHttpCommand(config)}</CodeBlock>
            <p className="field-hint">Other clients: the URL, with the header Authorization: Bearer &lt;token&gt;.</p>
            <CodeBlock wrap>{`${config.url}\nAuthorization: Bearer ${config.token}`}</CodeBlock>
          </>
        )}
      </Stack>
    </Section>
  );
}
