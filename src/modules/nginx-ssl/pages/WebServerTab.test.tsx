import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { ConfirmProvider } from "../../../app/ConfirmContext";
import type { Resource } from "../../../ui";
import type { NginxDetection } from "../api";
import WebServerTab from "./WebServerTab";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(async () => "") }));

const nginx = (over: Partial<NginxDetection> = {}): NginxDetection => ({
  found: true,
  managed_by: null,
  binary_path: "C:/Users/me/AppData/Local/Microsoft/WinGet/Links/nginx.exe",
  version: "nginx/1.31.8",
  config_path: "C:/nginx/conf/nginx.conf",
  package_manager: "winget",
  pid_file: null,
  running: false,
  source: "search",
  ...over,
});

function resource(data: NginxDetection): Resource<NginxDetection> {
  return {
    data,
    error: null,
    loading: false,
    refreshing: false,
    refresh: vi.fn(async () => {}),
    setData: vi.fn(),
  } as unknown as Resource<NginxDetection>;
}

function renderTab(data: NginxDetection, control?: { start: () => Promise<string>; stop: () => Promise<string> }) {
  const detection = resource(data);
  render(
    <ConfirmProvider>
      <WebServerTab
        server="nginx"
        label="Nginx"
        detection={detection}
        install={async () => ""}
        control={control}
        notFoundHint=""
        active="nginx"
        onSwitched={() => {}}
      />
    </ConfirmProvider>,
  );
  return detection;
}

afterEach(cleanup);

describe("WebServerTab start and stop", () => {
  it("offers Start for a stopped nginx DevsPro runs, and starts it", async () => {
    const start = vi.fn(async () => "nginx started");
    const detection = renderTab(nginx(), { start, stop: vi.fn() });
    expect(screen.queryByRole("button", { name: "Stop" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    await waitFor(() => expect(start).toHaveBeenCalled());
    expect(await screen.findByText("nginx started")).toBeTruthy();
    expect(detection.refresh).toHaveBeenCalled();
  });

  it("offers Stop for a running one", async () => {
    const stop = vi.fn(async () => "nginx stopped");
    renderTab(nginx({ running: true }), { start: vi.fn(), stop });
    expect(screen.queryByRole("button", { name: "Start" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Stop" }));
    await waitFor(() => expect(stop).toHaveBeenCalled());
  });

  it("leaves a bundle's nginx to the bundle, and says so", () => {
    renderTab(nginx({ managed_by: "Laragon", binary_path: "C:/laragon/bin/nginx/nginx.exe" }), {
      start: vi.fn(),
      stop: vi.fn(),
    });
    expect(screen.queryByRole("button", { name: "Start" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Stop" })).toBeNull();
    expect(screen.getByText("This Nginx came with Laragon, so start and stop it from Laragon.")).toBeTruthy();
    // Reload still works for it, as before.
    expect(screen.getByRole("button", { name: "Reload" })).toBeTruthy();
  });

  it("shows the failure plainly when it won't start", async () => {
    const start = vi.fn(async () => {
      throw "nginx: [emerg] bind() to 0.0.0.0:80 failed";
    });
    renderTab(nginx(), { start, stop: vi.fn() });
    fireEvent.click(screen.getByRole("button", { name: "Start" }));
    expect(await screen.findByText(/bind\(\) to 0\.0\.0\.0:80 failed/)).toBeTruthy();
  });

  it("offers neither without a control (Apache), as before", () => {
    renderTab(nginx());
    expect(screen.queryByRole("button", { name: "Start" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Stop" })).toBeNull();
  });
});
