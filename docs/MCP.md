# MCP server

DevsPro can let AI agents (Claude Code, Codex CLI, Gemini CLI, Cursor, Claude
Desktop, or anything else that speaks MCP) use its features through
[Model Context Protocol](https://modelcontextprotocol.io) tool calls. Agents get
**tools** (plus read-only resources and workflow prompts built on them): no
shell, no database file, no access to DevsPro's code. Every tool calls the same
Rust function the UI's `invoke()` reaches.

## Using it

1. **MCP Server** page → turn on *Let AI agents use DevsPro*.
2. **Pair an agent**: give it a name, choose which modules it may use, which
   kinds of tool, and the tool layout (grouped or full, below). Pairing creates
   a client with its own token.
3. **Connect**: DevsPro adds itself to the agent's MCP config (see below), or
   shows the command / JSON to add by hand.
4. Restart the agent's session. DevsPro's tools appear; DevsPro itself starts in
   the background the first time one is called.

## How an agent reaches DevsPro

```
agent ──stdio──▶ devspro --mcp-stdio --client <id>   (the bridge: no window, no Tauri)
                   │ answers initialize / server/discover / tools/list /
                   │ prompts/* / resources/list / resources/templates/list itself
                   │ on tools/call, resources/read: starts `devspro --background` if needed
                   ▼ loopback HTTP + bearer token
                 DevsPro app ── policy gate ── approval ── tool ── audit
```

- The bridge (`src-tauri/src/modules/mcp/bridge.rs`) is the same executable.
  It speaks MCP over newline-delimited JSON-RPC, both the legacy `initialize`
  handshake (2024-11-05 … 2025-11-25) and 2026-07-28 (`server/discover`,
  `_meta` versions, `resultType`).
- It answers the list requests from the built-in catalogs and a **read-only**
  look at the database, so an agent that never calls a DevsPro tool never
  starts DevsPro.
- The app's endpoint (`server.rs`) listens on `127.0.0.1` only, refuses requests
  with an `Origin` header or a foreign `Host`, and needs a paired client's
  token. It is DevsPro's own small API (`/v1/health`, `/v1/call`,
  `/v1/resource`), not MCP — except `/mcp` with direct HTTP on (below).

## Tool layout: grouped or full

Every tool on its own is ~167 definitions, about 32 000 tokens of the agent's
context before it does anything. So by default (`mcp_clients.tool_mode =
'grouped'`) an agent sees about 16 **grouped tools**, one per area, each taking
an `action` and that action's `arguments` (`grouped.rs`):

```json
{ "name": "docker", "arguments": { "action": "logs", "arguments": { "container": "web", "tail": 100 } } }
```

| Group | Modules |
|---|---|
| `web_server` | nginx-ssl, hosts |
| `docker` | docker |
| `databases` | databases, data-browser |
| `workers` / `scheduled` / `llm_traces` / `mail` / `redis` / `cleaner` / `ssh` / `sftp` / `http` | their module |
| `system` | dashboard, processes, memory, logs |
| `apps` | apps, ai, settings, remote-desktop |
| `files` | file-manager, env-diff |

`devspro_modules` stays a tool of its own.

- **Action names** are the tool's name without the group's prefix
  (`docker_list_containers` → `list_containers`, `workers_logs` → `logs`)
  when that stays unique in the group; otherwise the full name
  (`memory_snapshot` in `system`, `env_diff_read_file` in `files`). Names don't
  depend on the client.
- Each grouped tool's `action` enum, description and annotations come from the
  actions **this client may use** (the same visibility as full mode: scope,
  optional and switched-off modules, tiers, secrets); a group with none isn't
  listed. `readOnlyHint` only if every action reads, `destructiveHint` if any
  needs approval, `openWorldHint` if any runs commands.
- `action: "help"` (optionally `arguments: {"actions": [...]}`) returns each
  action's tool name, title, description, tier and argument schema. The bridge
  answers it without starting DevsPro.
- A call is translated to the real tool and takes exactly a direct call's path:
  policy, approval (the dialog shows the real tool), "always allow" and the
  activity log are all per real tool. An unknown action, or one the client may
  not use, is a JSON-RPC `-32602` listing the valid ones.
- A refusal for malformed arguments ("invalid arguments: …") comes back with
  that action's schema, so the agent can fix it in one retry.
- Real tool names are accepted too (tool descriptions mention them), when the
  client may use the tool. Arguments put next to `action` instead of inside
  `arguments` are understood.
- The server's `instructions` explain the layout; prompts name tools the way
  the client sees them ("`workers` action `logs`" or `workers_logs`).

**Full** lists every tool separately, as before, which lets the agent's own
permission prompts allow each tool on its own. The user picks the layout per
agent when pairing or editing it (`mcp_client_set_tool_mode`); the change
applies to the agent's next request. The bridge and direct HTTP share the same
code (`agent.rs`: `AgentBackend` over a `Link`), so both follow it.

## Prompts and resources

- **Prompts** (`prompts.rs`): a few workflows an agent can offer as slash
  commands — set up a local HTTPS site (Laravel folder or port), debug a failing
  worker, check that an email was sent, find what is using a port, inspect
  recent LLM trace errors. Each names the tools it leads to and is listed only
  when the agent may use every module those tools belong to (its scope, minus
  modules the user switched off). Text only; nothing runs until the agent calls
  a tool.
- **Resources** (`resources.rs`): read-only, offered as URI templates because
  which workers or containers exist keeps changing; `resources/list` is empty.
  `devspro://workers/{id}/log`, `devspro://scheduled/{id}/log`,
  `devspro://docker/{container}/log`, `devspro://site-logs/{source}`,
  `devspro://llm-traces/{id}`. A template is listed when its read tool is
  visible to the agent. Reading one is a call of that tool (`workers_logs`,
  `llm_traces_get`…) through `/v1/resource`: same policy, lock mode, pause and
  "MCP off" rules, logged as `resource:workers/log` etc., capped like tool
  results. Unknown URIs are "not found" without starting DevsPro.

## Direct HTTP (Advanced, off by default)

For MCP clients that can't start a program. **MCP Server → Advanced → Direct
HTTP** (`McpSettings.direct_http`) makes the app serve MCP Streamable HTTP at
`http://127.0.0.1:<port>/mcp`; while off (or MCP is off) `/mcp` is a 404.

- POST one JSON-RPC message, get one `application/json` answer (no SSE, no
  sessions: an `Mcp-Session-Id` is ignored). Notifications get 202. GET and
  DELETE get 405. Batches get 400.
- Same Origin/Host checks as the rest of the endpoint, and
  `Authorization: Bearer <the agent's token>` on every request (401 otherwise).
- Headers per spec: 2026-07-28 requests must carry `MCP-Protocol-Version`,
  `Mcp-Method` and, for `tools/call` / `prompts/get` / `resources/read`,
  `Mcp-Name` (plain or `=?base64?…?=`) matching the body, else 400 with
  `-32020` HeaderMismatch; an unsupported version is 400 with `-32022`, an
  unknown method 404 with `-32601`. Legacy requests may omit the version header
  (taken as 2025-03-26); a version we don't speak is 400.
- It is the bridge's own `protocol::Session` with an in-app backend: lists come
  from the same catalogs and scope, calls and reads go through `AppBackend`, so
  the policy, approvals and audit are the same.
- DevsPro must already be running: nothing starts it for an HTTP client. The
  URL changes if the configured port is taken at startup.
- The Connect dialog shows an agent's URL and token (and the
  `claude mcp add --transport http …` command) only on an explicit click,
  while unlocked and with direct HTTP on (`mcp_direct_http_config`). The token
  is that agent's whole access; revoking the agent cancels it.

Files under `<app data>/mcp/`: `settings.json`, `runtime.json` (port and pid of
the running server), `paused` (agents blocked), `clients/<id>.token`. The
database keeps only each token's SHA-256 (`mcp_clients`) and the call log
(`mcp_audit`).

## What an agent may do

Every tool has one **tier**:

| Tier | Meaning | Needs |
|---|---|---|
| read | lists, status, logs | — |
| write | start/stop, settings, easy to undo | — |
| destructive | delete, flush, kill, restore, overwrite | approval |
| exec | runs a command, SQL or file content of the agent's own | approval |
| elevated | goes through the OS administrator prompt | approval (and the prompt) |
| secret | returns a password | global switch + per-agent grant |

The policy gate (`policy.rs`) checks, in order: the client is active → the
module is in its scope → the user hasn't switched the module off → the lock
mode allows it → the tier is granted → approval.

- **Optional modules** (File Manager, Env Diff) are left out of "all modules";
  an agent only gets them when the user picks them.
- **Approval** (`approval.rs`): a dialog in the main window with the agent,
  tool and (redacted) arguments: *Allow once*, *Always allow* (per agent and
  tool, undoable on the MCP page), *Deny*. No answer in 2 minutes denies it. An
  OS notification is shown when the window isn't in front.
- **Lock screen**: by default agents keep working while DevsPro is locked (the
  lock screen isn't the app's security boundary; see `auth`). Approvals are
  only shown and answered after unlocking; the lock screen only says how many
  are waiting. Lock modes: always / after first unlock / never.
- **Remote servers**: tools that reach a server (SFTP sessions, installing a
  key over SSH) need the MCP page's *Let agents reach remote servers* switch
  and the saved host's own *AI agents may use this server* flag (SSH page);
  both default on and are checked on every call. Local SSH tools (keys,
  `~/.ssh/config`, the host list) aren't affected, but an agent can't edit,
  delete or forget the password of a host closed to agents.
- **Agent SFTP sessions** belong to the agent that opened them: no other agent
  (and no UI tab) can use them, and they're left out of the user's idle-timeout
  warning. They close after 10 minutes without a call, or when the agent is
  revoked.
- **Never exposed**: profile and lock-screen commands, saved browser logins,
  the generic `settings_set`, backup import, updater install, trusting a new
  SSH host key, interactive terminals, and MCP's own settings and pairing.

## Keeping DevsPro reachable

- With MCP on, closing the window keeps DevsPro in the tray.
- Tray → **Pause AI agent access** refuses every call and stops the bridge from
  starting DevsPro. Opening DevsPro yourself lifts it.
- Tray → **Quit**, when an agent was active in the last 10 minutes, asks:
  *Quit* (an agent may start DevsPro again), *Quit and block agents*, *Cancel*.
  On Windows, quitting also stops the nginx DevsPro started.
- One DevsPro per user (`tauri-plugin-single-instance`, release builds only).

## Connect

`connect.rs` follows each vendor's documentation:

| Agent | How |
|---|---|
| Claude Code | `claude mcp add --transport stdio --scope user devspro -- <exe> --mcp-stdio --client <id>` |
| Codex CLI | `codex mcp add devspro -- <exe> --mcp-stdio --client <id>` |
| Gemini CLI | `gemini mcp add -s user devspro <exe> -- --mcp-stdio --client <id>` |
| Cursor | `~/.cursor/mcp.json` → `mcpServers.devspro` (`"type": "stdio"`) |
| Claude Desktop | `claude_desktop_config.json` → `mcpServers.devspro` |

An existing `devspro` entry is replaced. JSON configs keep every other key; the
previous file is saved as `<file>.devspro-backup`, and a file that isn't plain
JSON (comments) is left alone with the snippet shown instead.

Pairings are per machine: backups don't carry them (a token is useless on
another machine, and so is the executable path).

## Enforce DevsPro first (per agent, off by default)

Agents tend to reach for the shell (`netstat`, `curl`, reading the hosts file)
even when a DevsPro tool does the job. **What it may use… → Enforce DevsPro
first** writes DevsPro's preference into the agent's *own* config (`enforce.rs`);
the agent is recognised from the name it was paired under.

| Agent | What is written |
|---|---|
| Claude Code | A `PreToolUse` hook in `~/.claude/settings.json` (matcher `Bash\|PowerShell\|Read\|Grep\|Glob\|WebFetch`, command `"<exe>" --mcp-guard --client <id>`) and a marked block in `~/.claude/CLAUDE.md` |
| Codex CLI | The block in `~/.codex/AGENTS.md` |
| Gemini CLI | The block in `~/.gemini/GEMINI.md` |
| Cursor, Claude Desktop | Not supported (no user-wide instructions file); the switch is disabled |

`CLAUDE_CONFIG_DIR` and `CODEX_HOME` are honoured. The block sits between
`<!-- devspro:enforce:start -->` and `<!-- devspro:enforce:end -->` and says,
in under 90 words, what DevsPro manages and to use its tools (with
`{"action":"help"}`) rather than shell commands, falling back to the shell only
when DevsPro has no matching action or fails. Every other setting and hook is
kept; our hook is the one whose command has `--mcp-guard --client <id>`.
Before DevsPro's first change to a file it is copied to
`<file>.devspro-backup` (an existing backup is kept). Turning it off, or
revoking the agent, removes exactly the hook entry and the block (the block
stays while another agent of the same kind still enforces); a file DevsPro
created and that is empty again is deleted. Both directions are idempotent.

### The guard (`--mcp-guard`)

`devspro.exe --mcp-guard --client <id>` (`guard.rs`) is checked in `main.rs`
next to `--mcp-stdio`, so it starts no window, runtime or app. It reads Claude
Code's hook JSON from stdin and, when a call matches a rule, exits **2** with
one line naming the tool, e.g.:

```
DevsPro manages listening ports and the processes holding them here. Use mcp__devspro__system (action ports_list; {"action":"help"} lists actions). If it has no matching action or fails, re-run this command with the comment "# devspro: <reason>" appended.
```

Rules: commands (where a shell would run them, so `git commit -m "…docker…"`
and heredoc bodies don't count) — docker, redis-cli, psql/mysql/mongosh/sqlcmd,
pg_dump/mysqldump, nginx/httpd, mkcert, `certutil -store`/`Cert:\`,
netstat/lsof/ss/Get-NetTCPConnection, tasklist/Get-Process/ps/top,
taskkill/Stop-Process/kill, systeminfo/Get-CimInstance/wmic/uname/free,
curl/wget/Invoke-WebRequest, ssh-keygen, sftp/scp, nvm, crontab/schtasks,
du and `Get-ChildItem -Recurse | Measure-Object -Sum`; paths — the hosts file
and `~/.ssh` (also for Read/Grep/Glob); WebFetch only for local URLs
(localhost, 127.x, `*.test`), since reading the web stays WebFetch's job.

It **allows** (exit 0) everything else, and also when: the command contains
`# devspro:` (the escape hatch); the input can't be parsed; MCP is off or
paused; the client is unknown, revoked or no longer enforced; the matching tool
isn't visible to that client (module out of scope or switched off, tier not
granted — `policy::Scope::tool_visible`); or anything fails. It reads only
`mcp/settings.json`, the `paused` marker and the database (read-only), and only
after a rule matched.

Try it by hand:

```
echo '{"tool_name":"Bash","tool_input":{"command":"netstat -ano"}}' | "<exe>" --mcp-guard --client claude-code; echo "exit $?"
```

## Adding a tool

1. Add it to `src-tauri/src/modules/mcp/tools/<module>.rs`: a `Tool` with a
   lower_snake_case name, a description written for an agent, the frontend
   module id, a tier, an argument schema (`"additionalProperties": false`) and a
   handler that calls the module's existing command. Arguments are parsed into
   a `#[serde(deny_unknown_fields)]` struct with `registry::parse`.
2. If a command's actions differ in risk, make two tools: a tool has one tier.
   A tool of a new module also needs its module in a group (`grouped.rs`);
   a test fails until it has one.
3. Cap big outputs (`tail_lines`, a `limit`). Results over 100 000 characters
   are cut by the protocol layer anyway.
4. If the module's page shows state the tool changes, add
   `useMcpChanged("<module id>", refresh)` to it.

`registry.rs` tests check names, schemas and module ids for every tool.

## Testing by hand

`npx @modelcontextprotocol/inspector <exe> --mcp-stdio --client <id>`, after
pairing `<id>` on the MCP page. With direct HTTP on, the inspector's
Streamable HTTP transport works too, with the URL and an
`Authorization: Bearer` header.
