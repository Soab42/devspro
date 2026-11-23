import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { MemoryRouter } from "react-router-dom";
import { ConfirmProvider } from "../../../app/ConfirmContext";

const state = vi.hoisted(() => ({
  status: {
    settings: { enabled: true, port: 4319, lock_mode: "always", allow_secrets: false, allow_remote_servers: true, direct_http: false },
    running: true,
    port: 4319,
    paused: false,
  },
  clients: [] as unknown[],
}));
const invoke = vi.hoisted(() =>
  vi.fn(async (command: string, args?: Record<string, unknown>): Promise<unknown> => {
    switch (command) {
      case "mcp_status":
        return state.status;
      case "mcp_clients_list":
        return state.clients;
      case "mcp_settings_set":
        state.status = { ...state.status, settings: args!.settings as typeof state.status.settings };
        return state.status;
      case "mcp_client_pair": {
        const client = {
          id: "claude-code",
          name: args!.name,
          modules: args!.modules,
          tiers: args!.tiers,
          alwaysAllow: [],
          createdAt: "2026-11-21T10:00:00Z",
          lastUsedAt: null,
          revokedAt: null,
        };
        state.clients = [client];
        return client;
      }
      case "mcp_connect_targets":
        return [
          { agent: "claude-code", label: "Claude Code", method: "cli", available: true, location: "C:/claude.exe", snippet: "claude mcp add --scope user devspro -- devspro.exe --mcp-stdio --client claude-code" },
          { agent: "cursor", label: "Cursor", method: "file", available: false, location: "C:/Users/u/.cursor/mcp.json", snippet: "{}" },
        ];
      case "mcp_connect":
        return "Added to Claude Code for every project.";
      case "mcp_direct_http_config":
        return { url: "http://127.0.0.1:4319/mcp", token: "tok123" };
      case "mcp_audit_recent":
        return [];
      default:
        return null;
    }
  }),
);
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: () => Promise.resolve(() => {}) }));

import McpPage from "./McpPage";

const settle = () => act(async () => undefined);

function renderPage() {
  return render(
    <MemoryRouter initialEntries={["/mcp"]}>
      <ConfirmProvider>
        <McpPage />
      </ConfirmProvider>
    </MemoryRouter>,
  );
}

beforeEach(() => {
  cleanup();
  invoke.mockClear();
  state.clients = [];
  state.status = {
    settings: { enabled: true, port: 4319, lock_mode: "always", allow_secrets: false, allow_remote_servers: true, direct_http: false },
    running: true,
    port: 4319,
    paused: false,
  };
});

describe("McpPage", () => {
  it("shows the server state and turns it off", async () => {
    renderPage();
    await settle();
    expect(screen.getByText("on · port 4319")).toBeDefined();
    fireEvent.click(screen.getByRole("switch", { name: /Let AI agents use DevsPro/ }));
    await settle();
    expect(invoke).toHaveBeenCalledWith("mcp_settings_set", {
      settings: { enabled: false, port: 4319, lock_mode: "always", allow_secrets: false, allow_remote_servers: true, direct_http: false },
    });
  });

  it("lets the user keep agents off remote servers", async () => {
    renderPage();
    await settle();
    const remote = screen.getByRole("switch", { name: /Let agents reach remote servers/ });
    expect(remote.getAttribute("aria-checked")).toBe("true");
    fireEvent.click(remote);
    await settle();
    expect(invoke).toHaveBeenCalledWith("mcp_settings_set", {
      settings: { enabled: true, port: 4319, lock_mode: "always", allow_secrets: false, allow_remote_servers: false, direct_http: false },
    });
  });

  it("pairs an agent with every module, then offers to connect it", async () => {
    renderPage();
    await settle();
    expect(screen.getByText("No agents yet")).toBeDefined();
    fireEvent.click(screen.getByRole("button", { name: "Pair an agent" }));
    fireEvent.click(screen.getByRole("button", { name: "Pair" }));
    await settle();
    expect(invoke).toHaveBeenCalledWith("mcp_client_pair", {
      name: "Claude Code",
      modules: null,
      tiers: ["read", "write", "destructive", "exec", "elevated"],
    });
    const dialog = screen.getByRole("dialog", { name: "Connect Claude Code" });
    expect(within(dialog).getByText(/claude mcp add --scope user devspro/)).toBeDefined();

    const connectButtons = within(dialog).getAllByRole("button", { name: "Connect" });
    expect((connectButtons[1] as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(connectButtons[0]);
    await settle();
    expect(invoke).toHaveBeenCalledWith("mcp_connect", { id: "claude-code", agent: "claude-code" });
    expect(within(dialog).getByText("Added to Claude Code for every project.")).toBeDefined();
  });

  it("turns on direct HTTP and shows its URL with a warning", async () => {
    renderPage();
    await settle();
    expect(screen.queryByText("http://127.0.0.1:4319/mcp")).toBeNull();
    const direct = screen.getByRole("switch", { name: /^Direct HTTP/ });
    expect(direct.getAttribute("aria-checked")).toBe("false");
    fireEvent.click(direct);
    await settle();
    expect(invoke).toHaveBeenCalledWith("mcp_settings_set", {
      settings: { enabled: true, port: 4319, lock_mode: "always", allow_secrets: false, allow_remote_servers: true, direct_http: true },
    });
    expect(screen.getByText("http://127.0.0.1:4319/mcp")).toBeDefined();
    expect(screen.getByText("A token is that agent's access")).toBeDefined();
  });

  it("reveals an agent's HTTP URL and token only when asked", async () => {
    state.status = { ...state.status, settings: { ...state.status.settings, direct_http: true } };
    state.clients = [
      { id: "cursor", name: "Cursor", modules: null, tiers: ["read"], alwaysAllow: [], createdAt: "2026-11-21T10:00:00Z", lastUsedAt: null, revokedAt: null },
    ];
    renderPage();
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    await settle();
    const dialog = screen.getByRole("dialog", { name: "Connect Cursor" });
    expect(within(dialog).queryByText(/tok123/)).toBeNull();
    expect(invoke).not.toHaveBeenCalledWith("mcp_direct_http_config", expect.anything());

    fireEvent.click(within(dialog).getByRole("button", { name: "Show URL and token" }));
    await settle();
    expect(invoke).toHaveBeenCalledWith("mcp_direct_http_config", { id: "cursor" });
    expect(
      within(dialog).getByText(
        'claude mcp add --transport http --scope user devspro http://127.0.0.1:4319/mcp --header "Authorization: Bearer tok123"',
      ),
    ).toBeDefined();

    fireEvent.click(within(dialog).getByRole("button", { name: "Hide" }));
    expect(within(dialog).queryByText(/tok123/)).toBeNull();
  });

  it("offers no HTTP connection while direct HTTP is off", async () => {
    state.clients = [
      { id: "cursor", name: "Cursor", modules: null, tiers: ["read"], alwaysAllow: [], createdAt: "2026-11-21T10:00:00Z", lastUsedAt: null, revokedAt: null },
    ];
    renderPage();
    await settle();
    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    await settle();
    const dialog = screen.getByRole("dialog", { name: "Connect Cursor" });
    expect(within(dialog).queryByRole("button", { name: "Show URL and token" })).toBeNull();
  });

  it("says when agent access is paused and resumes it", async () => {
    state.status = { ...state.status, paused: true };
    renderPage();
    await settle();
    expect(screen.getByText("Agent access is paused")).toBeDefined();
    fireEvent.click(screen.getByRole("button", { name: "Resume" }));
    await settle();
    expect(invoke).toHaveBeenCalledWith("mcp_set_paused", { paused: false });
  });
});
