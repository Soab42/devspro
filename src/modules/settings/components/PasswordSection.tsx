import { useEffect, useState } from "react";
import { type HelloStatus, helloStatus, setHello, useAuth } from "../../../auth/AuthContext";
import { NewPasswordFields, useNewPassword } from "../../../auth/NewPasswordFields";
import { Button, Callout, Field, Form, Section, Stack, Switch, TextInput } from "../../../ui";
import { KeyRound } from "../../../ui/icons";

/** Sets, changes or removes the open profile's password. */
export default function PasswordSection() {
  const { profile, changePassword } = useAuth();
  const [current, setCurrent] = useState("");
  const pw = useNewPassword();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState<string | null>(null);
  const [hello, setHelloState] = useState<HelloStatus | null>(null);
  const [helloBusy, setHelloBusy] = useState(false);
  const profileId = profile?.id;
  useEffect(() => {
    if (!profileId) return;
    helloStatus(profileId)
      .then(setHelloState)
      .catch(() => setHelloState(null));
  }, [profileId]);

  if (!profile) return null;

  async function toggleHello(on: boolean) {
    if (!profile) return;
    setHelloBusy(true);
    setError(null);
    try {
      setHelloState(await setHello(profile.id, on));
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setHelloBusy(false);
    }
  }
  const hasPassword = profile.has_password;
  const removing = hasPassword && pw.password.length === 0;

  async function handleSubmit() {
    if (!pw.confirmed() || (!hasPassword && pw.password.length === 0)) return;
    setBusy(true);
    setError(null);
    setDone(null);
    try {
      await changePassword(current, pw.password);
      setDone(removing ? "Password removed. DevsPro now opens without asking." : hasPassword ? "Password changed." : "Password set.");
      setCurrent("");
      pw.clear();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Section
      title="Password"
      icon={KeyRound}
      description={
        hasPassword
          ? "DevsPro asks for it when this profile is locked. Forgot it? The lock screen can reset it with your computer's administrator approval."
          : "This profile has none, so DevsPro opens without asking. Set one to lock it."
      }
    >
      <Form onSubmit={handleSubmit}>
        <Stack gap={4}>
          {hasPassword && (
            <Field label="Current password" htmlFor="settings-current-password">
              <TextInput
                id="settings-current-password"
                type="password"
                autoComplete="current-password"
                value={current}
                onChange={(e) => setCurrent(e.target.value)}
              />
            </Field>
          )}

          <NewPasswordFields
            state={pw}
            idPrefix="settings"
            label="New password"
            description={hasPassword ? "Leave empty to remove the password." : undefined}
          />

          {hasPassword && hello?.available && (
            <Switch
              checked={hello.enabled}
              disabled={helloBusy}
              onChange={(on) => void toggleHello(on)}
              label="Unlock with Windows Hello"
              description="Face, fingerprint or PIN instead of the password on the lock screen. The password keeps working; turning this on asks Windows Hello once."
            />
          )}

          {error && <Callout tone="danger">{error}</Callout>}
          {done && <Callout tone="success">{done}</Callout>}

          <div>
            <Button
              type="submit"
              variant={removing ? "secondary" : "primary"}
              loading={busy}
              disabled={pw.mismatch || (hasPassword ? current.length === 0 : pw.password.length === 0)}
            >
              {removing ? "Remove password" : hasPassword ? "Change password" : "Set password"}
            </Button>
          </div>
        </Stack>
      </Form>
    </Section>
  );
}
