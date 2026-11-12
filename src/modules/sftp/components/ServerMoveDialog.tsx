import { useEffect, useState } from "react";
import { Button, Callout, Field, FormRow, Icon, IconButton, Modal, Mono, Spinner, Stack, TextInput } from "../../../ui";
import { ModalFooter } from "../../../ui/Modal";
import { ArrowUp, ChevronRight, Copy, Folder, FolderInput } from "../../../ui/icons";
import type { SftpEntry } from "../../ssh/api";
import { errorMessage, joinPath, parentPath, splitBreadcrumb } from "../../ssh/utils";
import { countLabel } from "../bulk";
import { type ClashChoice, type ServerMoveKind, planServerMove, resolveClashes } from "../serverMoves";

export interface ServerMoveRun {
  from: string;
  to: string;
  replace: boolean;
  name: string;
}

/**
 * Picks where on the server to copy or move some entries: a path field plus
 * a browsable list of the folders there, opening in the current folder.
 * Names already taken in the destination are asked about once, for all of
 * them: replace, keep both (renamed "name (1).ext") or skip. A folder can't
 * go inside itself, and a move into the folder an entry is already in is
 * left out rather than run.
 */
export default function ServerMoveDialog({
  kind,
  entries,
  host,
  startDir,
  list,
  onRun,
  onClose,
}: {
  kind: ServerMoveKind;
  entries: SftpEntry[];
  host: string;
  startDir: string;
  list: (dir: string) => Promise<SftpEntry[]>;
  onRun: (runs: ServerMoveRun[], dir: string) => void;
  onClose: () => void;
}) {
  const verb = kind === "copy" ? "Copy" : "Move";
  const [dir, setDir] = useState(startDir);
  const [typed, setTyped] = useState(startDir);
  const [listing, setListing] = useState<SftpEntry[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [asking, setAsking] = useState(false);

  useEffect(() => {
    let cancelled = false;
    setListing(null);
    setError(null);
    list(dir)
      .then((entries) => !cancelled && setListing(entries))
      .catch((e) => !cancelled && setError(errorMessage(e)));
    return () => {
      cancelled = true;
    };
  }, [dir, list]);

  function go(path: string) {
    const next = path.trim() || "/";
    setDir(next);
    setTyped(next);
    setAsking(false);
  }

  const existing = (listing ?? []).map((e) => e.name);
  const steps = planServerMove(kind, entries, dir, existing);
  const blocked = steps.filter((s) => s.blocked);
  const clashes = steps.filter((s) => s.clash);
  const runnable = steps.length - blocked.length;
  const folders = (listing ?? []).filter((e) => e.is_dir).sort((a, b) => a.name.localeCompare(b.name));
  const what = entries.length === 1 ? `"${entries[0].name}"` : countLabel(entries.length);

  function finish(choice: ClashChoice) {
    const runs = resolveClashes(steps, choice, dir, existing);
    if (runs.length > 0) onRun(runs, dir);
    onClose();
  }

  const footer = asking ? (
    <ModalFooter start={<Button onClick={() => setAsking(false)}>Back</Button>}>
      <Button onClick={() => finish("skip")}>Skip {clashes.length === 1 ? "it" : "them"}</Button>
      <Button onClick={() => finish("keep-both")}>Keep both</Button>
      <Button variant="danger" onClick={() => finish("replace")}>
        Replace
      </Button>
    </ModalFooter>
  ) : (
    <ModalFooter>
      <Button onClick={onClose}>Cancel</Button>
      <Button
        variant="primary"
        icon={kind === "copy" ? Copy : FolderInput}
        disabled={listing === null || runnable === 0 || typed.trim() !== dir}
        onClick={() => (clashes.length > 0 ? setAsking(true) : finish("skip"))}
      >
        {verb} here
      </Button>
    </ModalFooter>
  );

  return (
    <Modal
      title={`${verb} ${what}`}
      description={`To another folder on ${host}.`}
      icon={kind === "copy" ? Copy : FolderInput}
      onClose={onClose}
      footer={footer}
    >
      {asking ? (
        <Stack gap={3}>
          <p>
            {clashes.length === 1 ? "An item" : `${clashes.length} items`} with the same name already{" "}
            {clashes.length === 1 ? "exists" : "exist"} in <Mono>{dir}</Mono>:
          </p>
          <ul className="sftp-move-clashes">
            {clashes.map((c) => (
              <li key={c.from}>
                <Mono truncate>{c.name}</Mono>
              </li>
            ))}
          </ul>
          <p className="u-muted">
            Replace deletes what is there first, folders included. Keep both gives the new{" "}
            {clashes.length === 1 ? "one" : "ones"} a numbered name.
          </p>
        </Stack>
      ) : (
        <Stack gap={4}>
          <Field label="Destination folder" htmlFor="sftp-move-dir" hint="Type a path and press Enter, or open a folder below.">
            <FormRow>
              <TextInput
                id="sftp-move-dir"
                mono
                className="u-flex-1"
                value={typed}
                onChange={(e) => setTyped(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    go(typed);
                  }
                }}
                onBlur={() => typed.trim() !== dir && go(typed)}
              />
              <IconButton icon={ArrowUp} label="Up one level" disabled={dir === "/"} onClick={() => go(parentPath(dir))} />
            </FormRow>
          </Field>

          <nav className="sftp-move-crumbs" aria-label="Destination path">
            {splitBreadcrumb(dir).map((crumb, i) => (
              <span key={crumb.path} className="sftp-move-crumb">
                {i > 0 && <Icon icon={ChevronRight} size="xs" />}
                <Button variant="link" size="sm" onClick={() => go(crumb.path)}>
                  {crumb.label}
                </Button>
              </span>
            ))}
          </nav>

          <div className="sftp-move-folders" role="list" aria-label={`Folders in ${dir}`}>
            {error ? (
              <Callout tone="danger">{error}</Callout>
            ) : listing === null ? (
              <Spinner />
            ) : folders.length === 0 ? (
              <p className="u-muted sftp-move-empty">No folders in here.</p>
            ) : (
              folders.map((f) => (
                <button key={f.path} type="button" role="listitem" className="sftp-move-folder" onClick={() => go(joinPath(dir, f.name))}>
                  <Icon icon={Folder} size="sm" />
                  <span className="sftp-move-folder-name">{f.name}</span>
                  <Icon icon={ChevronRight} size="xs" />
                </button>
              ))
            )}
          </div>

          {blocked.length > 0 && (
            <Callout tone="warning">
              {blocked.length === entries.length
                ? blocked[0].blocked
                : `${countLabel(blocked.length)} will be left out: ${blocked.map((b) => b.blocked).join(" ")}`}
            </Callout>
          )}
        </Stack>
      )}
    </Modal>
  );
}
