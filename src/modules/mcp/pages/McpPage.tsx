import { useCallback, useEffect, useState } from "react";
import { useConfirm } from "../../../app/ConfirmContext";
import { TIER_LABEL } from "../../../app/mcp";
import { useModule } from "../../../app/ModuleRegistry";
import {
  Badge,
  Button,
  Callout,
  DataTable,
  Field,
  Menu,
  Modal,
  ModalFooter,
  Mono,
  Page,
  Section,
  Select,
  Stack,
  StatusPill,
  Switch,
  Tabs,
  statusOf,
  useResource,
  type Column,
} from "../../../ui";
import { Activity, Bot, Pencil, Play, Plug, Plus, RefreshCw, ShieldCheck, Trash2 } from "../../../ui/icons";
import {
  directHttpUrl,
  forgetAlwaysAllow,
  getStatus,
  listClients,
  onStatusChanged,
  pairClient,
  recentActivity,
  revokeClient,
  saveSettings,
  setEnforce,
  setPaused,
  setToolMode,
  updateClient,
  type AuditEntry,
  type LockMode,
  type McpClient,
  type McpSettings,
} from "../api";
import { ConnectModal } from "../components/ConnectModal";
import { ScopeForm, type ScopeValue } from "../components/ScopeForm";

const LOCK_MODES: { value: LockMode; label: string }[] = [
  { value: "always", label: "Agents keep working while DevsPro is locked" },
  { value: "after_first_unlock", label: "Only once DevsPro has been unlocked since it started" },
  { value: "never", label: "Agents stop while DevsPro is locked" },
];

function when(iso: string | null): string {
  if (!iso) return "never";
  const date = new Date(iso);
  return Number.isNaN(date.getTime()) ? iso : date.toLocaleString();
}

function scopeText(client: McpClient): string {
  if (!client.modules) return "All modules";
  return client.modules.length === 1 ? "1 module" : `${client.modules.length} modules`;
}

type Tab = "agents" | "activity";

export default function McpPage() {
  const module = useModule("mcp");
  const confirmAction = useConfirm();
  const status = useResource(getStatus);
  const clients = useResource(listClients);
  const [tab, setTab] = useState<Tab>("agents");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [form, setForm] = useState<McpClient | "new" | null>(null);
  const [connectFor, setConnectFor] = useState<McpClient | null>(null);
  const [rulesFor, setRulesFor] = useState<McpClient | null>(null);

  const refreshStatus = status.refresh;
  useEffect(() => {
    let off: (() => void) | undefined;
    let gone = false;
    onStatusChanged(() => void refreshStatus())
      .then((unlisten) => (gone ? unlisten() : (off = unlisten)))
      .catch(() => {});
    return () => {
      gone = true;
      off?.();
    };
  }, [refreshStatus]);

  const data = status.data;
  const settings = data?.settings;

  async function run<T>(action: () => Promise<T>): Promise<T | undefined> {
    setBusy(true);
    setError(null);
    try {
      return await action();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
      return undefined;
    } finally {
      setBusy(false);
    }
  }

  function change(patch: Partial<McpSettings>) {
    if (!settings) return;
    void run(async () => status.setData(await saveSettings({ ...settings, ...patch })));
  }

  async function submitScope(value: ScopeValue) {
    if (form === "new") {
      const client = await pairClient(value.name, value.modules, value.tiers, value.toolMode);
      await clients.refresh();
      setForm(null);
      setConnectFor(client);
    } else if (form) {
      await updateClient(form.id, value.modules, value.tiers);
      if (value.toolMode !== form.toolMode) await setToolMode(form.id, value.toolMode);
      if (value.enforce !== form.enforce) await setEnforce(form.id, value.enforce);
      await clients.refresh();
      setForm(null);
    }
  }

  async function revoke(client: McpClient) {
    const ok = await confirmAction(
      `${client.name} loses access at once: its next call is refused. Its entry stays in the agent's own configuration until you remove it there${client.enforce ? "; what Enforce DevsPro first added there is removed now" : ""}.`,
      { title: `Revoke ${client.name}?`, confirmLabel: "Revoke", danger: true },
    );
    if (ok) await run(async () => {
      await revokeClient(client.id);
      await clients.refresh();
    });
  }

  const pill = !data
    ? null
    : data.paused
      ? <StatusPill variant="warn" label="paused" />
      : data.running
        ? <StatusPill variant="ok" label={`on · port ${data.port}`} />
        : <StatusPill variant="neutral" label="off" />;

  const active = (clients.data ?? []).filter((c) => !c.revokedAt);
  const revoked = (clients.data ?? []).filter((c) => c.revokedAt);

  const columns: Column<McpClient>[] = [
    {
      key: "name",
      header: "Agent",
      render: (c) => (
        <Stack gap={1}>
          <strong>{c.name}</strong>
          <Mono variant="chip">{c.id}</Mono>
        </Stack>
      ),
      sortValue: (c) => c.name,
    },
    { key: "scope", header: "May use", render: (c) => scopeText(c) },
    {
      key: "tiers",
      header: "Kinds of tool",
      render: (c) => (
        <Stack direction="row" gap={1} wrap>
          {c.tiers.map((t) => (
            <Badge key={t} size="sm" tone={t === "read" || t === "write" ? "neutral" : "warning"}>
              {TIER_LABEL[t]}
            </Badge>
          ))}
        </Stack>
      ),
      priority: 3,
    },
    {
      key: "layout",
      header: "Tools",
      render: (c) => (
        <Stack direction="row" gap={1} align="center" wrap>
          {c.toolMode === "full" ? "Full" : "Grouped"}
          {c.enforce && (
            <Badge size="sm" tone="info">
              enforced
            </Badge>
          )}
        </Stack>
      ),
      sortValue: (c) => c.toolMode,
      priority: 2,
    },
    { key: "used", header: "Last used", render: (c) => when(c.lastUsedAt), sortValue: (c) => c.lastUsedAt ?? "" },
    {
      key: "actions",
      header: "",
      align: "end",
      priority: 1,
      render: (c) => (
        <Stack direction="row" gap={1} justify="flex-end">
          <Button size="sm" icon={Plug} onClick={() => setConnectFor(c)}>
            Connect
          </Button>
          <Menu
            size="sm"
            items={[
              { key: "scope", label: "What it may use…", icon: Pencil, onClick: () => setForm(c) },
              {
                key: "rules",
                label: c.alwaysAllow.length ? `Always allowed (${c.alwaysAllow.length})…` : "Always allowed…",
                icon: ShieldCheck,
                onClick: () => setRulesFor(c),
              },
              { key: "revoke", label: "Revoke…", icon: Trash2, danger: true, separatorBefore: true, onClick: () => void revoke(c) },
            ]}
          />
        </Stack>
      ),
    },
  ];

  return (
    <Page
      title={module.label}
      icon={module.icon}
      status={statusOf(status)}
      description="Lets AI agents (Claude Code, Codex, Gemini CLI, Cursor, Claude Desktop) use DevsPro's features through MCP tool calls, and only through them: no shell, no files, no code. You decide which agent may use what, and approve anything destructive."
      actions={
        <Button
          variant="secondary"
          icon={RefreshCw}
          loading={status.refreshing || clients.refreshing}
          onClick={() => void Promise.all([status.refresh(), clients.refresh()])}
        >
          Refresh
        </Button>
      }
    >
      <Stack gap={5}>
        {error && (
          <Callout tone="danger" onDismiss={() => setError(null)}>
            {error}
          </Callout>
        )}

        <Section title="Server" meta={pill}>
          {settings && (
            <Stack gap={5}>
              <Switch
                label="Let AI agents use DevsPro"
                description="While on, closing the window keeps DevsPro in the tray, and an agent that needs it starts it in the background."
                checked={settings.enabled}
                disabled={busy}
                onChange={(enabled) => change({ enabled })}
              />
              {data?.paused && (
                <Callout
                  tone="warning"
                  title="Agent access is paused"
                  actions={
                    <Button size="sm" icon={Play} onClick={() => void run(async () => {
                      await setPaused(false);
                      await status.refresh();
                    })}>
                      Resume
                    </Button>
                  }
                >
                  Every call is refused, and agents can't start DevsPro, until you resume (or open DevsPro yourself
                  after quitting).
                </Callout>
              )}
              <Field label="While DevsPro is locked" htmlFor="mcp-lock-mode">
                <Select
                  id="mcp-lock-mode"
                  value={settings.lock_mode}
                  options={LOCK_MODES}
                  disabled={busy}
                  onChange={(v) => change({ lock_mode: v as LockMode })}
                />
              </Field>
              <Switch
                label="Allow tools that reveal passwords"
                description="Database credentials and .env files. Each agent must also be given this kind of tool. Off unless you need it."
                checked={settings.allow_secrets}
                disabled={busy}
                onChange={(allow_secrets) => change({ allow_secrets })}
              />
              <Switch
                label="Let agents reach remote servers (SSH, SFTP)"
                description="Agents can open SFTP sessions and install keys on your saved SSH hosts. You can also close single hosts to agents on the SSH page."
                checked={settings.allow_remote_servers}
                disabled={busy}
                onChange={(allow_remote_servers) => change({ allow_remote_servers })}
              />
            </Stack>
          )}
        </Section>

        {settings && (
          <Section
            title="Advanced"
            description="For MCP clients that can't start a program. Agents that can should use the normal connection."
          >
            <Stack gap={4}>
              <Switch
                label="Direct HTTP"
                description="DevsPro also serves MCP over HTTP on this computer only (127.0.0.1). Agents connect with their URL and token, and DevsPro must already be running: it isn't started for them."
                checked={settings.direct_http}
                disabled={busy || !settings.enabled}
                onChange={(direct_http) => change({ direct_http })}
              />
              {settings.direct_http && (
                <>
                  <Field label="URL">
                    <Mono>{directHttpUrl(data?.port ?? settings.port)}</Mono>
                  </Field>
                  <Callout tone="warning" title="A token is that agent's access">
                    Anything that has an agent's token can do whatever that agent may, without pairing. Keep it out
                    of shared or committed config files. Get an agent's token from its Connect dialog; revoking the
                    agent cancels it. The URL changes if port {settings.port} is taken when DevsPro starts.
                  </Callout>
                </>
              )}
            </Stack>
          </Section>
        )}

        <Tabs
          ariaLabel="MCP"
          active={tab}
          onChange={(id) => setTab(id as Tab)}
          tabs={[
            { id: "agents", label: "Agents", icon: Bot, badge: active.length ? <Badge size="sm">{active.length}</Badge> : undefined },
            { id: "activity", label: "Activity", icon: Activity },
          ]}
        />

        {tab === "agents" ? (
          <Section
            title="Paired agents"
            actions={
              <Button variant="primary" icon={Plus} onClick={() => setForm("new")}>
                Pair an agent
              </Button>
            }
          >
            <DataTable
              columns={columns}
              rows={active}
              rowKey={(c) => c.id}
              loading={clients.data === null && !clients.error}
              empty={{
                icon: Bot,
                title: "No agents yet",
                description: "Pair an agent, then connect it: DevsPro adds itself to the agent's MCP configuration.",
              }}
            />
            {revoked.length > 0 && (
              <p className="field-hint">
                Revoked: {revoked.map((c) => c.name).join(", ")}. Pair again to give access back.
              </p>
            )}
          </Section>
        ) : (
          <ActivityTab clients={clients.data ?? []} />
        )}
      </Stack>

      {form && (
        <ScopeForm
          client={form === "new" ? undefined : form}
          secretsAllowed={settings?.allow_secrets ?? false}
          onSubmit={submitScope}
          onClose={() => setForm(null)}
        />
      )}
      {connectFor && (
        <ConnectModal
          client={connectFor}
          directHttp={Boolean(settings?.enabled && settings.direct_http)}
          onClose={() => setConnectFor(null)}
        />
      )}
      {rulesFor && (
        <RulesModal
          client={rulesFor}
          onChanged={(c) => {
            setRulesFor(c);
            void clients.refresh();
          }}
          onClose={() => setRulesFor(null)}
        />
      )}
    </Page>
  );
}

/** The tools this agent runs without asking, each with "Ask again". */
function RulesModal({
  client,
  onChanged,
  onClose,
}: {
  client: McpClient;
  onChanged: (client: McpClient) => void;
  onClose: () => void;
}) {
  const [error, setError] = useState<string | null>(null);
  const forget = useCallback(
    (tool: string | null) =>
      forgetAlwaysAllow(client.id, tool)
        .then(onChanged)
        .catch((e) => setError(e instanceof Error ? e.message : String(e))),
    [client.id, onChanged],
  );

  return (
    <Modal
      title={`Always allowed for ${client.name}`}
      description="Tools you told DevsPro not to ask about again for this agent."
      icon={ShieldCheck}
      onClose={onClose}
      footer={
        <ModalFooter
          start={
            client.alwaysAllow.length > 0 && (
              <Button variant="danger" onClick={() => void forget(null)}>
                Ask again for all
              </Button>
            )
          }
        >
          <Button variant="primary" onClick={onClose}>
            Done
          </Button>
        </ModalFooter>
      }
    >
      <Stack gap={3}>
        {client.alwaysAllow.length === 0 && <p>None: DevsPro asks before every tool that needs approval.</p>}
        {client.alwaysAllow.map((tool) => (
          <Stack key={tool} direction="row" gap={3} align="center" justify="space-between">
            <Mono>{tool}</Mono>
            <Button size="sm" onClick={() => void forget(tool)}>
              Ask again
            </Button>
          </Stack>
        ))}
        {error && <Callout tone="danger">{error}</Callout>}
      </Stack>
    </Modal>
  );
}

const OUTCOME: Record<AuditEntry["outcome"], { variant: "ok" | "bad" | "warn"; label: string }> = {
  ok: { variant: "ok", label: "done" },
  error: { variant: "bad", label: "failed" },
  denied: { variant: "warn", label: "refused" },
};

/** Every tool call agents made, newest first. */
function ActivityTab({ clients }: { clients: McpClient[] }) {
  const activity = useResource(() => recentActivity(200), { pollMs: 5000 });
  const names = new Map(clients.map((c) => [c.id, c.name]));
  const columns: Column<AuditEntry>[] = [
    { key: "at", header: "When", render: (e) => when(e.at), sortValue: (e) => e.at },
    { key: "agent", header: "Agent", render: (e) => names.get(e.clientId) ?? e.clientId },
    { key: "tool", header: "Tool", render: (e) => <Mono>{e.tool}</Mono>, sortValue: (e) => e.tool },
    {
      key: "outcome",
      header: "Result",
      render: (e) => <StatusPill variant={OUTCOME[e.outcome].variant} label={OUTCOME[e.outcome].label} />,
    },
    { key: "message", header: "Details", render: (e) => e.message ?? e.arguments, priority: 3 },
    { key: "ms", header: "Time", align: "end", render: (e) => `${e.durationMs} ms`, sortValue: (e) => e.durationMs },
  ];
  return (
    <Section title="Activity" description="The last 200 calls. Credentials in arguments are replaced with ***.">
      <DataTable
        columns={columns}
        rows={activity.data ?? []}
        rowKey={(e) => String(e.id)}
        loading={activity.data === null && !activity.error}
        empty={{ icon: Activity, title: "No calls yet", description: "Calls agents make show up here as they happen." }}
      />
    </Section>
  );
}
