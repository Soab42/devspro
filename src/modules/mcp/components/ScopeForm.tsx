import { useState } from "react";
import { modules as allModules } from "../../../app/ModuleRegistry";
import { TIER_LABEL, type McpTier } from "../../../app/mcp";
import { Button, Callout, Checkbox, Field, Modal, ModalFooter, SegmentedControl, Stack, TextInput } from "../../../ui";
import { Bot } from "../../../ui/icons";
import { DEFAULT_TIERS, OPTIONAL_MODULES, type McpClient, type ToolMode } from "../api";

const TIER_ORDER: McpTier[] = ["read", "write", "destructive", "exec", "elevated", "secret"];

const TIER_HINT: Record<McpTier, string> = {
  read: "Lists, statuses, logs. Runs without asking.",
  write: "Start, stop, settings. Runs without asking.",
  destructive: "Delete, flush, kill, restore. Asks you each time.",
  exec: "Saves or runs a command, SQL or file of its own. Asks you each time.",
  elevated: "Uses the administrator prompt. Asks you each time.",
  secret: "Returns passwords. Also needs the switch on this page.",
};

const TOOL_MODE_HINT: Record<ToolMode, string> = {
  grouped: "About 16 tools, one per area, each with an action. Uses far less of the agent's context.",
  full: "Every tool separately. Lets the agent's own permission prompts allow each tool on its own.",
};

export const AGENT_PRESETS = ["Claude Code", "Codex CLI", "Gemini CLI", "Cursor", "Claude Desktop"];

type Scope = "all" | "some";

export interface ScopeValue {
  name: string;
  modules: string[] | null;
  tiers: McpTier[];
  toolMode: ToolMode;
}

/**
 * Pairs a new agent (no `client`) or changes what a paired one may use.
 * Which modules, and which kinds of tool, are the whole of an agent's scope.
 */
export function ScopeForm({
  client,
  secretsAllowed,
  onSubmit,
  onClose,
}: {
  client?: McpClient;
  secretsAllowed: boolean;
  onSubmit: (value: ScopeValue) => Promise<void>;
  onClose: () => void;
}) {
  const [name, setName] = useState(client?.name ?? AGENT_PRESETS[0]);
  const [scope, setScope] = useState<Scope>(client?.modules ? "some" : "all");
  const [picked, setPicked] = useState<Set<string>>(
    new Set(client?.modules ?? allModules.filter((m) => !OPTIONAL_MODULES.includes(m.id)).map((m) => m.id)),
  );
  const [tiers, setTiers] = useState<Set<McpTier>>(new Set(client?.tiers ?? DEFAULT_TIERS));
  const [toolMode, setToolMode] = useState<ToolMode>(client?.toolMode ?? "grouped");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const toggle = <T,>(set: Set<T>, item: T, on: boolean) => {
    const next = new Set(set);
    if (on) next.add(item);
    else next.delete(item);
    return next;
  };

  async function submit() {
    if (!name.trim()) {
      setError("Give the agent a name.");
      return;
    }
    if (scope === "some" && picked.size === 0) {
      setError("Pick at least one module.");
      return;
    }
    setBusy(true);
    setError(null);
    try {
      await onSubmit({
        name: name.trim(),
        modules: scope === "all" ? null : [...picked],
        tiers: TIER_ORDER.filter((t) => tiers.has(t)),
        toolMode,
      });
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
      setBusy(false);
    }
  }

  return (
    <Modal
      title={client ? `What ${client.name} may use` : "Pair an AI agent"}
      description={
        client
          ? undefined
          : "Pairing gives one agent its own access, which you can narrow or revoke at any time. Next you'll connect it."
      }
      icon={Bot}
      size="lg"
      onClose={onClose}
      footer={
        <ModalFooter>
          <Button onClick={onClose} disabled={busy}>
            Cancel
          </Button>
          <Button variant="primary" onClick={() => void submit()} loading={busy}>
            {client ? "Save" : "Pair"}
          </Button>
        </ModalFooter>
      }
    >
      <Stack gap={5}>
        {!client && (
          <Field label="Agent" htmlFor="mcp-agent-name" hint="A name you'll recognise in approvals and the activity log.">
            <Stack gap={2}>
              <SegmentedControl<string>
                ariaLabel="Agent"
                value={AGENT_PRESETS.includes(name) ? name : ""}
                onChange={setName}
                options={AGENT_PRESETS.map((p) => ({ value: p, label: p }))}
              />
              <TextInput id="mcp-agent-name" value={name} onChange={(e) => setName(e.target.value)} />
            </Stack>
          </Field>
        )}

        <Field label="Modules">
          <Stack gap={3}>
            <SegmentedControl<Scope>
              ariaLabel="Modules"
              value={scope}
              onChange={setScope}
              options={[
                { value: "all", label: "All modules" },
                { value: "some", label: "Only these" },
              ]}
            />
            {scope === "all" ? (
              <p className="field-hint">
                Every module except File Manager and Env Diff, which an agent only gets when you pick them: agents
                have their own file tools, and .env files hold secrets.
              </p>
            ) : (
              <Stack direction="row" gap={4} wrap>
                {allModules.map((m) => (
                  <Checkbox
                    key={m.id}
                    label={OPTIONAL_MODULES.includes(m.id) ? `${m.label} (optional)` : m.label}
                    checked={picked.has(m.id)}
                    onChange={(on) => setPicked((s) => toggle(s, m.id, on))}
                  />
                ))}
              </Stack>
            )}
          </Stack>
        </Field>

        <Field label="Kinds of tool">
          <Stack gap={2}>
            {TIER_ORDER.map((tier) => (
              <Checkbox
                key={tier}
                label={`${TIER_LABEL[tier]} — ${TIER_HINT[tier]}`}
                checked={tiers.has(tier)}
                disabled={tier === "secret" && !secretsAllowed && !tiers.has("secret")}
                onChange={(on) => setTiers((s) => toggle(s, tier, on))}
              />
            ))}
          </Stack>
        </Field>

        <Field label="Tool layout">
          <Stack gap={2}>
            <SegmentedControl<ToolMode>
              ariaLabel="Tool layout"
              value={toolMode}
              onChange={setToolMode}
              options={[
                { value: "grouped", label: "Grouped (recommended)" },
                { value: "full", label: "Full" },
              ]}
            />
            <p className="field-hint">{TOOL_MODE_HINT[toolMode]}</p>
          </Stack>
        </Field>

        {error && <Callout tone="danger">{error}</Callout>}
      </Stack>
    </Modal>
  );
}
