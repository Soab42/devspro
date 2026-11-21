import { useEffect, useState } from "react";
import { type HelloStatus, deviceAuthWords, helloStatus, useAuth } from "./AuthContext";
import {
  Button,
  Callout,
  Field,
  Form,
  Icon,
  IconButton,
  Select,
  Stack,
  TextInput,
} from "../ui";
import { Eye, EyeOff, Lock } from "../ui/icons";
import ResetPassword from "./ResetPassword";
import { approvalsCount, onApprovalsChanged } from "../app/mcp";
import "./Auth.css";

/**
 * How many AI agent calls are waiting for approval — the count only: what
 * they want, and with which arguments, shows after unlocking.
 */
function AgentsWaiting() {
  const [count, setCount] = useState(0);

  useEffect(() => {
    let off: (() => void) | undefined;
    let gone = false;
    const load = () =>
      void approvalsCount()
        .then((n) => !gone && setCount(typeof n === "number" ? n : 0))
        .catch(() => {});
    load();
    onApprovalsChanged(load)
      .then((unlisten) => (gone ? unlisten() : (off = unlisten)))
      .catch(() => {});
    return () => {
      gone = true;
      off?.();
    };
  }, []);

  if (count === 0) return null;
  return (
    <Callout tone="warning" title={count === 1 ? "An AI agent is waiting for you" : `${count} AI agent requests are waiting`}>
      Unlock to see what it wants to do and allow or deny it.
    </Callout>
  );
}

function initials(name: string): string {
  const parts = name.trim().split(/\s+/).filter(Boolean);
  if (parts.length === 0) return "?";
  if (parts.length === 1) return parts[0].slice(0, 2).toUpperCase();
  return (parts[0][0] + parts[parts.length - 1][0]).toUpperCase();
}

export default function LockScreen() {
  const { profiles, unlock, unlockWithHello, error } = useAuth();
  const [profileId, setProfileId] = useState(profiles[0]?.id ?? "");
  const [password, setPassword] = useState("");
  const [reveal, setReveal] = useState(false);
  const [busy, setBusy] = useState(false);
  const [resetting, setResetting] = useState(false);

  const activeId = profileId || profiles[0]?.id;
  const activeProfile = profiles.find((p) => p.id === activeId) ?? profiles[0];
  // A profile made without a password opens with a plain "Continue".
  const needsPassword = activeProfile?.has_password ?? true;

  // Windows Hello, or device authentication on Linux, where it is set up and
  // turned on for this profile. Its kind decides what the button says.
  const [hello, setHello] = useState<HelloStatus["kind"] | false>(false);
  useEffect(() => {
    setHello(false);
    if (!activeId || !needsPassword) return;
    let current = true;
    helloStatus(activeId)
      .then((s) => current && setHello(s.available && s.enabled ? (s.kind ?? "windows-hello") : false))
      .catch(() => undefined);
    return () => {
      current = false;
    };
  }, [activeId, needsPassword]);

  async function handleHello() {
    if (!activeId) return;
    setBusy(true);
    try {
      await unlockWithHello(activeId);
    } catch {
      // surfaced via context `error`
    } finally {
      setBusy(false);
    }
  }

  async function handleSubmit() {
    if (!activeId) return;
    setBusy(true);
    try {
      await unlock(activeId, needsPassword ? password : "");
    } catch {
      // surfaced via context `error`
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="auth-screen">
      <div className="auth-card">
        <div className="auth-brand">
          <span className="auth-mark" aria-hidden="true">
            DP
          </span>
          <span className="auth-wordmark">DevsPro</span>
        </div>

        {resetting && activeProfile ? (
          <ResetPassword profile={activeProfile} onBack={() => setResetting(false)} />
        ) : (
          <Form onSubmit={handleSubmit}>
            <Stack gap={5}>
              <div>
                <h1 className="auth-title">
                  <Icon icon={Lock} size="md" />
                  Locked
                </h1>
                <p className="auth-subtitle">
                  {needsPassword ? "Enter your password to continue." : "This profile has no password."}
                </p>
              </div>
              <AgentsWaiting />

              {profiles.length > 1 ? (
                <Field label="Profile" htmlFor="lock-profile">
                  {/* Was the last native <select> in the app — under WebKitGTK it
                      renders with GTK's own colours and ignores our theme, which
                      is the exact bug the custom Select exists to avoid. */}
                  <Select
                    id="lock-profile"
                    value={activeId ?? ""}
                    onChange={setProfileId}
                    options={profiles.map((p) => ({
                      value: p.id,
                      label: p.display_name,
                    }))}
                    aria-label="Profile"
                  />
                </Field>
              ) : (
                activeProfile && (
                  <div className="auth-identity">
                    <span className="auth-avatar" aria-hidden="true">
                      {initials(activeProfile.display_name)}
                    </span>
                    <span className="auth-identity-name">
                      {activeProfile.display_name}
                    </span>
                  </div>
                )
              )}

              {needsPassword && (
                <Field label="Password" htmlFor="lock-password">
                  <div className="dt-cell-inline">
                    <TextInput
                      id="lock-password"
                      type={reveal ? "text" : "password"}
                      autoFocus
                      autoComplete="current-password"
                      value={password}
                      onChange={(e) => setPassword(e.target.value)}
                      className="u-flex-1"
                    />
                    <IconButton
                      icon={reveal ? EyeOff : Eye}
                      label={reveal ? "Hide password" : "Show password"}
                      onClick={() => setReveal((v) => !v)}
                    />
                  </div>
                </Field>
              )}

              {error && <Callout tone="danger">{error}</Callout>}

              <Button type="submit" variant="primary" size="lg" fullWidth loading={busy} autoFocus={!needsPassword}>
                {needsPassword ? "Unlock" : "Continue"}
              </Button>
              {hello && (
                <Button icon={deviceAuthWords(hello).icon} size="lg" fullWidth disabled={busy} onClick={() => void handleHello()}>
                  {deviceAuthWords(hello).button}
                </Button>
              )}
              {needsPassword && (
                <Button variant="link" fullWidth disabled={busy} onClick={() => setResetting(true)}>
                  Forgot password?
                </Button>
              )}
            </Stack>
          </Form>
        )}
      </div>
    </div>
  );
}
