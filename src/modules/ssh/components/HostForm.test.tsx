import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { SshHost } from "../api";
import HostForm from "./HostForm";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => invoke(...args) }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn() }));

const host: SshHost = {
  id: "h1",
  name: "Prod",
  host: "prod.example.com",
  port: 22,
  username: "deploy",
  auth: "agent",
  key_path: null,
  created_at: "",
  has_saved_password: false,
  mcp_allowed: false,
};

function renderForm(existing?: SshHost) {
  const onSaved = vi.fn();
  render(<HostForm host={existing} keys={[]} onSaved={onSaved} onCancel={() => {}} />);
  return onSaved;
}
const agentsSwitch = () => screen.getByRole("switch", { name: "AI agents may use this server" });
const submit = (label: string) =>
  act(async () => {
    fireEvent.click(screen.getByRole("button", { name: label }));
  });
const type = (id: string, value: string) =>
  fireEvent.change(document.getElementById(id)!, { target: { value } });
const saveCall = () => invoke.mock.calls.find(([command]) => command === "ssh_hosts_save");

beforeEach(() => {
  cleanup();
  invoke.mockReset();
  invoke.mockImplementation(async (command: string) => (command === "ssh_config_identities" ? [] : host));
});

describe("HostForm", () => {
  it("lets agents use a new host unless the user says otherwise", async () => {
    renderForm();
    expect(agentsSwitch().getAttribute("aria-checked")).toBe("true");
    type("ssh-host-name", "Staging");
    type("ssh-host-address", "staging.example.com");
    type("ssh-host-user", "deploy");
    await submit("Add host");
    expect(saveCall()?.[1]).toMatchObject({ id: null, name: "Staging", mcpAllowed: true });
  });

  it("shows a host's agent setting and saves the change", async () => {
    const onSaved = renderForm(host);
    expect(agentsSwitch().getAttribute("aria-checked")).toBe("false");
    fireEvent.click(agentsSwitch());
    await submit("Save changes");
    expect(saveCall()?.[1]).toMatchObject({ id: "h1", name: "Prod", mcpAllowed: true });
    expect(onSaved).toHaveBeenCalledWith(host);
  });
});
