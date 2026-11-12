import { invoke } from "@tauri-apps/api/core";

export const getSetting = (key: string) =>
  invoke<string | null>("settings_get", { key });
export const setSetting = (key: string, value: string) =>
  invoke<void>("settings_set", { key, value });

/** The command "Open in editor" runs, with the file path appended. */
export const EXTERNAL_EDITOR_KEY = "external_editor";
export const DEFAULT_EXTERNAL_EDITOR = "code";

export const getExternalEditor = async (): Promise<string> =>
  (await getSetting(EXTERNAL_EDITOR_KEY).catch(() => null))?.trim() ||
  DEFAULT_EXTERNAL_EDITOR;

export const autostartSetEnabled = (enabled: boolean) =>
  invoke<void>("autostart_set_enabled", { enabled });
export const autostartIsEnabled = () => invoke<boolean>("autostart_is_enabled");

/* ---- Backup & restore ---- */

export type BackupSection = "sites" | "workers" | "settings" | "ca";
export type BackupMode = "merge" | "replace";

export interface BackupSectionCount {
  section: BackupSection;
  count: number;
}

export interface BackupInspection {
  exported_at: string;
  version: number;
  sections: BackupSectionCount[];
}

export interface BackupImportSummary {
  imported: BackupSectionCount[];
  ca_backups: string[];
  needs_apply: boolean;
  note: string;
}

export const backupExport = (path: string) =>
  invoke<BackupInspection>("backup_export", { path });
export const backupInspect = (path: string) =>
  invoke<BackupInspection>("backup_inspect", { path });
export const backupImport = (
  path: string,
  sections: BackupSection[],
  mode: BackupMode,
) => invoke<BackupImportSummary>("backup_import", { path, sections, mode });

/* ---- Terminal: which shell local terminals run, and where ---- */

/** Keys shared with `src-tauri/src/modules/ssh/shells.rs`. */
export const TERMINAL_KEYS = {
  shell: "terminal.shell",
  shellProgram: "terminal.shell_program",
  shellArgs: "terminal.shell_args",
  start: "terminal.start",
  startDir: "terminal.start_dir",
  lastDir: "terminal.last_dir",
} as const;

/** `""` is the system default; otherwise a detected shell's id, or `custom`. */
export const CUSTOM_SHELL = "custom";
export type StartFolder = "home" | "last" | "custom";

export interface ShellOption {
  id: string;
  label: string;
  program: string;
  args: string[];
}

export interface ShellList {
  shells: ShellOption[];
  default_program: string;
  default_args: string[];
}

export const terminalShells = () => invoke<ShellList>("terminal_shells");

/** Where an AI agent starts when no project is chosen on the AI page. */
export const AI_KEYS = {
  start: "ai.start",
  startDir: "ai.start_dir",
} as const;

/**
 * The folder an agent should start in when no project is chosen: the custom
 * folder from Settings, or null for the home folder (what it always was).
 */
export async function aiDefaultFolder(): Promise<string | null> {
  const [start, dir] = await Promise.all([
    getSetting(AI_KEYS.start).catch(() => null),
    getSetting(AI_KEYS.startDir).catch(() => null),
  ]);
  return start === "custom" && dir?.trim() ? dir.trim() : null;
}

/** "pwsh.exe" from a full path, for labels. */
export function programName(program: string): string {
  return program.split(/[\\/]/).filter(Boolean).pop() ?? program;
}
