import { useEffect, useRef, useState } from "react";
import { useNavigate, useSearchParams } from "react-router-dom";
import { useModule } from "../../../app/ModuleRegistry";
import { usePopoutHandoff } from "../../../app/popoutState";
import { Badge, Callout, Page, statusOf, useResource } from "../../../ui";
import { SshHost, listHosts, sftpConnect, sftpDisconnect } from "../../ssh/api";
import { useConnectFlow } from "../../ssh/components/useConnectFlow";
import { errorMessage } from "../../ssh/utils";
import SftpTab, {
  PaneLayout,
  SftpControls,
  readPaneLayout,
  storePaneLayout,
} from "../components/SftpTab";
import {
  type SftpSessionInfo,
  addSftpSession,
  removeSftpSession,
  replaceSftpSession,
  setActiveSftpSession,
  useSftpSessions,
} from "../sessionStore";

/**
 * The SFTP module: a two-pane file browser per connected host. Opens with
 * `?host=<id>` (from the SSH module's host rows) to connect straight away;
 * the parameter is consumed once so a reload doesn't reconnect.
 *
 * Connections live in `sessionStore`, not here: leaving the page keeps them
 * open, and they end on Disconnect or when DevsPro closes.
 */
export default function SftpPage() {
  const module = useModule("sftp");
  const hosts = useResource(listHosts);
  const connectFlow = useConnectFlow();
  const [params, setParams] = useSearchParams();
  const navigate = useNavigate();

  const [error, setError] = useState<string | null>(null);
  const { sessions, active } = useSftpSessions();
  const setActive = setActiveSftpSession;
  const [connecting, setConnecting] = useState(false);
  const [layout, setLayout] = useState<PaneLayout>(readPaneLayout);
  function changeLayout(next: PaneLayout) {
    setLayout(next);
    storePaneLayout(next);
  }

  const hostList = hosts.data ?? [];
  const liveCount = sessions.filter((s) => !s.dropped).length;

  // A popped-out window reconnects to the host in front (`?host=`, the same
  // deep link the SSH module uses); with nothing connected it starts empty.
  usePopoutHandoff(() => {
    const session = sessions.find((s) => s.id === active);
    return session ? { params: { host: session.host.id } } : null;
  });

  async function connect(host: SshHost) {
    setConnecting(true);
    setError(null);
    try {
      const id = await connectFlow.run(host, (creds) =>
        sftpConnect(host.id, creds),
      );
      if (id === null) return;
      addSftpSession({ id, host });
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setConnecting(false);
    }
  }

  /** A lost connection, opened again in its own tab, folders and all. */
  async function reconnect(lost: SftpSessionInfo) {
    setConnecting(true);
    setError(null);
    try {
      const id = await connectFlow.run(lost.host, (creds) => sftpConnect(lost.host.id, creds));
      if (id === null) return;
      replaceSftpSession(lost.id, { id, host: lost.host });
      void sftpDisconnect(lost.id).catch(() => undefined);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setConnecting(false);
    }
  }

  async function disconnect(id: string) {
    removeSftpSession(id);
    await sftpDisconnect(id).catch(() => undefined);
  }

  // Deep link: wait for the host list, connect once, drop the parameter.
  const wanted = params.get("host");
  const connectRef = useRef(connect);
  connectRef.current = connect;
  useEffect(() => {
    if (!wanted || !hosts.data) return;
    const host = hosts.data.find((h) => h.id === wanted);
    setParams({}, { replace: true });
    if (host) void connectRef.current(host);
    else setError("That host no longer exists.");
  }, [wanted, hosts.data, setParams]);

  return (
    <Page
      title={module.label}
      icon={module.icon}
      status={statusOf(hosts)}
      meta={
        // A lost connection's tab stays (for Reconnect), but it isn't connected.
        liveCount > 0 && <Badge tone="accent">{liveCount} connected</Badge>
      }
      actions={
        <SftpControls
          sessions={sessions}
          activeId={active}
          hosts={hostList}
          connecting={connecting}
          layout={layout}
          onLayoutChange={changeLayout}
          onActivate={setActive}
          onConnect={connect}
          onDisconnect={disconnect}
        />
      }
      fill
    >
      {error && (
        <Callout tone="danger" onDismiss={() => setError(null)}>
          {error}
        </Callout>
      )}
      <SftpTab
        sessions={sessions}
        activeId={active}
        hosts={hostList}
        layout={layout}
        connecting={connecting}
        onConnect={connect}
        onReconnect={reconnect}
        onAddHost={() => navigate("/ssh")}
      />
      {connectFlow.element}
    </Page>
  );
}
