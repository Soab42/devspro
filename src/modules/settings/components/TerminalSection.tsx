import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { Button, Field, FormRow, Section, SegmentedControl, Select, Stack, TextInput } from "../../../ui";
import { Bot, FolderOpen, Server, SquareTerminal } from "../../../ui/icons";
import { IDLE_TIMEOUT_KEY, IDLE_TIMEOUT_OPTIONS } from "../../ssh/idle";
import {
  AI_KEYS,
  CUSTOM_SHELL,
  type ShellList,
  type StartFolder,
  TERMINAL_KEYS,
  getSetting,
  programName,
  setSetting,
  terminalShells,
} from "../api";

/** A text setting saved when the field is left (or Enter is pressed), like External editor. */
function useTextSetting(key: string) {
  const [value, setValue] = useState("");
  useEffect(() => {
    getSetting(key)
      .then((v) => setValue(v ?? ""))
      .catch(() => {});
  }, [key]);
  return {
    value,
    setValue,
    save: (next = value) => {
      const trimmed = next.trim();
      setValue(trimmed);
      setSetting(key, trimmed).catch(console.error);
    },
  };
}

function useChoiceSetting<V extends string>(key: string, fallback: V) {
  const [value, setValue] = useState<V>(fallback);
  useEffect(() => {
    getSetting(key)
      .then((v) => v && setValue(v as V))
      .catch(() => {});
  }, [key]);
  return {
    value,
    set: (next: V) => {
      setValue(next);
      setSetting(key, next).catch(console.error);
    },
  };
}

async function pickFolder(title: string): Promise<string | null> {
  const picked = await open({ directory: true, multiple: false, title });
  return typeof picked === "string" ? picked : null;
}

/** A path field with a Browse button, saved on blur, Enter or a pick. */
function PathField({
  id,
  label,
  setting,
  browse,
  placeholder,
}: {
  id: string;
  label: string;
  setting: ReturnType<typeof useTextSetting>;
  browse: () => Promise<string | null>;
  placeholder: string;
}) {
  return (
    <Field label={label} htmlFor={id}>
      <FormRow>
        <TextInput
          id={id}
          mono
          className="u-flex-1"
          placeholder={placeholder}
          value={setting.value}
          onChange={(e) => setting.setValue(e.target.value)}
          onBlur={() => setting.save()}
          onKeyDown={(e) => {
            if (e.key === "Enter") (e.target as HTMLInputElement).blur();
          }}
        />
        <Button
          variant="secondary"
          icon={FolderOpen}
          onClick={async () => {
            const picked = await browse();
            if (picked) setting.save(picked);
          }}
        >
          Browse…
        </Button>
      </FormRow>
    </Field>
  );
}

/**
 * Which shell local terminals run, with which arguments, and where they
 * start — for the side terminal, the Terminal page and popped-out windows
 * alike. Nothing set is exactly the old behaviour: the system default shell
 * in the home folder. Read when a terminal starts, so a change applies to the
 * next one and running shells carry on.
 */
export function TerminalSection() {
  const [list, setList] = useState<ShellList | null>(null);
  const shell = useChoiceSetting<string>(TERMINAL_KEYS.shell, "");
  const program = useTextSetting(TERMINAL_KEYS.shellProgram);
  const args = useTextSetting(TERMINAL_KEYS.shellArgs);
  const start = useChoiceSetting<StartFolder>(TERMINAL_KEYS.start, "home");
  const startDir = useTextSetting(TERMINAL_KEYS.startDir);

  useEffect(() => {
    terminalShells()
      .then(setList)
      .catch(() => setList({ shells: [], default_program: "", default_args: [] }));
  }, []);

  const shells = list?.shells ?? [];
  const systemLabel = list?.default_program ? `System default (${programName(list.default_program)})` : "System default";
  const options = [
    { value: "", label: systemLabel },
    ...shells.map((s) => ({ value: s.id, label: s.label })),
    // A saved shell this machine no longer has stays visible, so the
    // dropdown never silently shows something else.
    ...(shell.value && shell.value !== CUSTOM_SHELL && list && !shells.some((s) => s.id === shell.value)
      ? [{ value: shell.value, label: `${shell.value} (not found)` }]
      : []),
    { value: CUSTOM_SHELL, label: "Custom program…" },
  ];

  const chosen = shells.find((s) => s.id === shell.value);
  const defaultArgs = shell.value === "" ? (list?.default_args ?? []) : shell.value === CUSTOM_SHELL ? [] : (chosen?.args ?? []);

  function chooseShell(next: string) {
    shell.set(next);
    // The old shell's arguments rarely suit the new one (-NoLogo means
    // nothing to cmd), so they go with it.
    if (args.value) args.save("");
  }

  return (
    <Section
      title="Terminal"
      icon={SquareTerminal}
      description="The shell local terminals run and the folder they start in — the side terminal, the Terminal page and popped-out windows. Changes apply to the next terminal you open."
    >
      <Stack gap={4}>
        <Field label="Default shell" inline description="The side terminal's + menu can open any of these as well.">
          <Select aria-label="Default shell" options={options} value={shell.value} onChange={chooseShell} menuWidth="content" />
        </Field>

        {shell.value === CUSTOM_SHELL && (
          <Field label="Program" htmlFor="terminal-shell-program" description="The full path to the shell, or a name on your PATH.">
            <FormRow>
              <TextInput
                id="terminal-shell-program"
                mono
                className="u-flex-1"
                placeholder={navigator.userAgent.includes("Windows") ? "C:\\tools\\nu.exe" : "/usr/bin/fish"}
                value={program.value}
                onChange={(e) => program.setValue(e.target.value)}
                onBlur={() => program.save()}
                onKeyDown={(e) => {
                  if (e.key === "Enter") (e.target as HTMLInputElement).blur();
                }}
              />
              <Button
                variant="secondary"
                icon={FolderOpen}
                onClick={async () => {
                  const picked = await open({ directory: false, multiple: false, title: "Choose a shell program" });
                  if (typeof picked === "string") program.save(picked);
                }}
              >
                Browse…
              </Button>
            </FormRow>
          </Field>
        )}

        <Field
          label="Shell arguments"
          htmlFor="terminal-shell-args"
          hint={
            defaultArgs.length > 0
              ? `Leave empty for the shell's own: ${defaultArgs.join(" ")}`
              : "Leave empty to start the shell with none."
          }
        >
          <TextInput
            id="terminal-shell-args"
            mono
            placeholder={defaultArgs.join(" ")}
            value={args.value}
            onChange={(e) => args.setValue(e.target.value)}
            onBlur={() => args.save()}
            onKeyDown={(e) => {
              if (e.key === "Enter") (e.target as HTMLInputElement).blur();
            }}
          />
        </Field>

        <Field
          label="Start folder"
          inline
          description={
            start.value === "last"
              ? "Where the side terminal last was, when the shell reports its folder. Otherwise your home folder."
              : start.value === "custom"
                ? "Always this folder."
                : "Your home folder."
          }
        >
          <SegmentedControl
            ariaLabel="Start folder"
            size="md"
            value={start.value}
            onChange={start.set}
            options={[
              { value: "home", label: "Home" },
              { value: "last", label: "Last used" },
              { value: "custom", label: "Custom" },
            ]}
          />
        </Field>

        {start.value === "custom" && (
          <PathField
            id="terminal-start-dir"
            label="Folder"
            setting={startDir}
            placeholder="Choose a folder"
            browse={() => pickFolder("Choose where terminals start")}
          />
        )}
      </Stack>
    </Section>
  );
}

/** Where an AI agent's terminal starts when no project is chosen on the AI page. */
export function AiAgentsSection() {
  const start = useChoiceSetting<"home" | "custom">(AI_KEYS.start, "home");
  const startDir = useTextSetting(AI_KEYS.startDir);

  return (
    <Section
      title="AI agents"
      icon={Bot}
      description="Where an agent starts when no project is chosen on the AI page. Choosing a project there still wins."
    >
      <Stack gap={4}>
        <Field label="Start folder" inline description={start.value === "custom" ? "Always this folder." : "Your home folder."}>
          <SegmentedControl
            ariaLabel="AI agent start folder"
            size="md"
            value={start.value}
            onChange={start.set}
            options={[
              { value: "home", label: "Home" },
              { value: "custom", label: "Custom" },
            ]}
          />
        </Field>
        {start.value === "custom" && (
          <PathField
            id="ai-start-dir"
            label="Folder"
            setting={startDir}
            placeholder="Choose a folder"
            browse={() => pickFolder("Choose where AI agents start")}
          />
        )}
      </Stack>
    </Section>
  );
}

/**
 * Disconnecting SSH terminals and SFTP connections nobody has used for a
 * while. Never by default, which is how it always was.
 */
export function RemoteSessionsSection() {
  const timeout = useChoiceSetting<string>(IDLE_TIMEOUT_KEY, "0");
  return (
    <Section
      title="Remote sessions"
      icon={Server}
      description="SSH terminals and SFTP connections, on any page and while DevsPro is in the background. A connection the server or network drops is always noticed within about 90 seconds and offers Reconnect."
    >
      <Field
        label="Disconnect when unused for"
        inline
        description="Typing and new output in a terminal, and any file action, count as use. A minute's notice comes first, with Stay connected."
      >
        <Select
          aria-label="Disconnect when unused for"
          options={IDLE_TIMEOUT_OPTIONS}
          value={timeout.value || "0"}
          onChange={timeout.set}
        />
      </Field>
    </Section>
  );
}
