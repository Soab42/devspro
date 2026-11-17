import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { ConfirmProvider } from "../../../app/ConfirmContext";
import type { AgentStatus } from "../api";
import { resetAiSessions } from "../sessionStore";
import AiPage from "./AiPage";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => invoke(...args) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: () => Promise.resolve(() => {}) }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn(async () => null) }));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn() }));
vi.mock("../../../app/ModuleRegistry", () => ({ useModule: () => ({ label: "AI agents", icon: () => null }) }));

// What each session's terminal was asked to run.
const terminals: { command: unknown }[] = [];
vi.mock("../../../ui/Terminal", () => ({
  default: (props: { command: unknown }) => {
    terminals.push(props);
    return null;
  },
}));

const gemini: AgentStatus = {
  id: "gemini-cli",
  name: "Gemini CLI",
  vendor: "Google",
  description: "",
  command: "gemini",
  args: [],
  install: "npm install -g @google/gemini-cli",
  homepage: null,
  installed: false,
  path: null,
  custom: false,
  launch: ["gemini"],
  install_shell: ["sh", "-c"],
  install_run: "load-nvm; npm install -g @google/gemini-cli",
  needs_node: true,
};
const claude: AgentStatus = {
  ...gemini,
  id: "claude-code",
  name: "Claude Code",
  command: "claude",
  install: "curl -fsSL https://claude.ai/install.sh | bash",
  install_run: "check-curl; curl -fsSL https://claude.ai/install.sh | bash",
  needs_node: false,
};

let npm: boolean;
let nodeInstall: () => Promise<string>;

beforeEach(() => {
  resetAiSessions();
  terminals.length = 0;
  npm = false;
  nodeInstall = async () => "installed Node LTS";
  invoke.mockReset();
  invoke.mockImplementation(async (cmd: string) => {
    switch (cmd) {
      case "ai_agents_list":
        return [gemini, claude];
      case "ai_npm_available":
        return npm;
      case "ai_install_node": {
        const out = await nodeInstall();
        npm = true;
        return out;
      }
      case "ai_default_folder":
      case "settings_get":
        return null;
      default:
        return null;
    }
  });
});
afterEach(cleanup);

function renderPage() {
  render(
    <ConfirmProvider>
      <AiPage />
    </ConfirmProvider>,
  );
}

const cardOf = async (name: string) =>
  (await screen.findByText(name)).closest(".card") as HTMLElement;

const lastRun = () => (terminals[terminals.length - 1]?.command as { exec: { args: string[] } }).exec.args.slice(-1)[0];

describe("installing an agent", () => {
  it("runs a native installer straight away, without asking about npm", async () => {
    renderPage();
    fireEvent.click(within(await cardOf("Claude Code")).getByRole("button", { name: "Install" }));
    await waitFor(() => expect(lastRun()).toBe(claude.install_run));
    expect(invoke).not.toHaveBeenCalledWith("ai_npm_available");
  });

  it("runs an npm install at once when npm is there", async () => {
    npm = true;
    renderPage();
    fireEvent.click(within(await cardOf("Gemini CLI")).getByRole("button", { name: "Install" }));
    await waitFor(() => expect(lastRun()).toBe(gemini.install_run));
    expect(invoke).not.toHaveBeenCalledWith("ai_install_node");
  });

  it("offers Node.js first when npm is missing, then carries on with the agent", async () => {
    renderPage();
    fireEvent.click(within(await cardOf("Gemini CLI")).getByRole("button", { name: "Install" }));
    const dialog = await screen.findByRole("dialog");
    expect(dialog.textContent).toMatch(/npm is required to install Gemini CLI/);
    fireEvent.click(within(dialog).getByRole("button", { name: "Install Node.js" }));

    await waitFor(() => expect(lastRun()).toBe(gemini.install_run));
    expect(invoke).toHaveBeenCalledWith("ai_install_node");
  });

  it("does nothing when Node.js is declined", async () => {
    renderPage();
    fireEvent.click(within(await cardOf("Gemini CLI")).getByRole("button", { name: "Install" }));
    const dialog = await screen.findByRole("dialog");
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await act(async () => {});
    expect(invoke).not.toHaveBeenCalledWith("ai_install_node");
    expect(terminals).toHaveLength(0);
  });

  it("says why, and starts nothing, when Node.js can't be installed", async () => {
    nodeInstall = async () => {
      throw "winget was cancelled";
    };
    renderPage();
    fireEvent.click(within(await cardOf("Gemini CLI")).getByRole("button", { name: "Install" }));
    fireEvent.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "Install Node.js" }));

    expect(await screen.findByText(/Node.js couldn't be installed, so Gemini CLI wasn't either: winget was cancelled/)).toBeTruthy();
    expect(terminals).toHaveLength(0);
  });
});
