import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { ConfirmProvider } from "../../../app/ConfirmContext";
import type { AppStatus } from "../api";
import AppsPage, { headerText } from "./AppsPage";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => invoke(...args) }));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn() }));
vi.mock("../../../app/ModuleRegistry", () => ({ useModule: () => ({ label: "Apps", icon: () => null }) }));

const app = (over: Partial<AppStatus>): AppStatus => ({
  id: "x",
  name: "X",
  category: "Essentials",
  description: "",
  method: "winget",
  homepage: null,
  installed: false,
  can_auto_install: true,
  available_versions: [],
  live_versions: false,
  ...over,
});

const APPS = [
  app({ id: "git", name: "Git", installed: true }),
  app({ id: "codex", name: "Codex CLI", method: "npm", category: "AI coding tool" }),
  app({ id: "cloudflared", name: "cloudflared", method: "binary", category: "Networking" }),
];

beforeEach(() => {
  invoke.mockReset();
  invoke.mockImplementation(async (cmd: string, args?: { selections: { id: string }[] }) => {
    if (cmd === "apps_list") return APPS;
    if (cmd === "apps_install_batch")
      return args!.selections.map((s) => ({ id: s.id, success: true, message: "installed" }));
    throw new Error(`unexpected ${cmd}`);
  });
});
afterEach(cleanup);

function renderPage() {
  render(
    <ConfirmProvider>
      <AppsPage />
    </ConfirmProvider>,
  );
}

const rowOf = (name: string) => screen.getByText(name).closest("tr") as HTMLElement;

async function confirmInstall() {
  const dialog = await screen.findByRole("dialog");
  fireEvent.click(within(dialog).getByRole("button", { name: "Install" }));
}

describe("AppsPage", () => {
  it("offers Install on each row that isn't installed, and none on one that is", async () => {
    renderPage();
    await screen.findByText("Codex CLI");
    expect(within(rowOf("Codex CLI")).getByRole("button", { name: "Install" })).toBeTruthy();
    expect(within(rowOf("cloudflared")).getByRole("button", { name: "Install" })).toBeTruthy();
    expect(within(rowOf("Git")).queryByRole("button", { name: "Install" })).toBeNull();
  });

  it("installs just that row from its own button, leaving the ticked rows ticked", async () => {
    renderPage();
    await screen.findByText("Codex CLI");
    fireEvent.click(within(rowOf("cloudflared")).getByRole("checkbox"));
    fireEvent.click(within(rowOf("Codex CLI")).getByRole("button", { name: "Install" }));
    await confirmInstall();

    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("apps_install_batch", { selections: [{ id: "codex", version: null }] }),
    );
    await waitFor(() => expect(screen.getByRole("button", { name: /Install selected \(1\)/ })).toBeTruthy());
  });

  it("still installs the ticked rows together", async () => {
    renderPage();
    await screen.findByText("Codex CLI");
    fireEvent.click(within(rowOf("Codex CLI")).getByRole("checkbox"));
    fireEvent.click(within(rowOf("cloudflared")).getByRole("checkbox"));
    fireEvent.click(screen.getByRole("button", { name: /Install selected \(2\)/ }));
    await confirmInstall();

    await waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("apps_install_batch", {
        selections: [
          { id: "codex", version: null },
          { id: "cloudflared", version: null },
        ],
      }),
    );
  });
});

describe("headerText", () => {
  it("names the package manager the system tools come from", () => {
    expect(headerText(APPS)).toMatch(/^Install developer tools\. System packages come from winget and ask for /);
  });

  it("leaves the manager out when only unprivileged tools are listed", () => {
    expect(headerText([APPS[1]])).toMatch(/^Install developer tools\. System packages ask for /);
  });
});
