import { useEffect, useState } from "react";
import { Button, Callout } from "../ui";
import { Clock } from "../ui/icons";
import { type IdleSession, onIdleClosed, onIdleWarning, remoteKeepAlive } from "../modules/ssh/idle";

/**
 * A minute's notice before the idle timeout (Settings → Remote sessions)
 * disconnects remote sessions, on whatever page is open, with Stay connected.
 * The backend sends it while the page that shows those sessions is closed
 * too, so this lives in the shell.
 */
export function IdleWarning() {
  const [pending, setPending] = useState<{ sessions: IdleSession[]; until: number } | null>(null);
  // Only ticks the countdown; the time itself is read fresh on every render,
  // so the first one after a warning doesn't count from when this mounted.
  const [, setTick] = useState(0);

  useEffect(() => {
    const offs: Array<() => void> = [];
    let gone = false;
    const keep = (off: () => void) => (gone ? off() : offs.push(off));
    onIdleWarning(({ sessions, seconds }) =>
      setPending((prev) => {
        // Add to what is already announced, keeping the earlier deadline.
        const known = new Set(prev?.sessions.map((s) => s.id));
        return {
          sessions: [...(prev?.sessions ?? []), ...sessions.filter((s) => !known.has(s.id))],
          until: prev?.until ?? Date.now() + seconds * 1000,
        };
      }),
    )
      .then(keep)
      .catch(() => undefined);
    onIdleClosed(({ id }) =>
      setPending((prev) => {
        if (!prev) return prev;
        const sessions = prev.sessions.filter((s) => s.id !== id);
        return sessions.length > 0 ? { ...prev, sessions } : null;
      }),
    )
      .then(keep)
      .catch(() => undefined);
    return () => {
      gone = true;
      offs.forEach((off) => off());
    };
  }, []);

  useEffect(() => {
    if (!pending) return;
    const timer = window.setInterval(() => setTick((n) => n + 1), 1000);
    return () => window.clearInterval(timer);
  }, [pending]);

  if (!pending) return null;
  const seconds = Math.max(0, Math.round((pending.until - Date.now()) / 1000));
  const names = [...new Set(pending.sessions.map((s) => s.name))].join(", ");
  const count = pending.sessions.length;

  return (
    <div className="idle-warning">
      <Callout
        tone="warning"
        icon={Clock}
        title={`${count === 1 ? "A remote session" : `${count} remote sessions`} will disconnect ${seconds > 0 ? `in ${seconds} s` : "now"}`}
        onDismiss={() => setPending(null)}
        actions={
          <Button
            variant="primary"
            size="sm"
            onClick={() => {
              void remoteKeepAlive(pending.sessions.map((s) => s.id)).catch(() => undefined);
              setPending(null);
            }}
          >
            Stay connected
          </Button>
        }
      >
        Nothing has happened on {names} for a while. Settings → Remote sessions sets how long that is.
      </Callout>
    </div>
  );
}
