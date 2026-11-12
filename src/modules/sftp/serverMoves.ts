import { joinPath, parentPath } from "../ssh/utils";

/** Copy or move between folders on the server. */
export type ServerMoveKind = "copy" | "move";

/** What to do with an entry whose name is already taken in the destination. */
export type ClashChoice = "replace" | "keep-both" | "skip";

/** One entry's part in a copy or move. */
export interface MoveStep {
  name: string;
  from: string;
  to: string;
  /** Something with this name is already in the destination. */
  clash: boolean;
  /** Why this one can't go: into itself, or already there for a move. */
  blocked: string | null;
}

/**
 * "report (1).pdf", "report (2).pdf"… — the first name not taken. The
 * extension stays at the end; a dotfile or a folder has none.
 */
export function keepBothName(name: string, taken: Set<string>): string {
  const dot = name.lastIndexOf(".");
  const [stem, ext] = dot > 0 ? [name.slice(0, dot), name.slice(dot)] : [name, ""];
  for (let n = 1; ; n += 1) {
    const candidate = `${stem} (${n})${ext}`;
    if (!taken.has(candidate)) return candidate;
  }
}

/**
 * Where each entry would go in `dir`, and what stands in the way. `existing`
 * is what `dir` holds now.
 */
export function planServerMove(
  kind: ServerMoveKind,
  entries: { name: string; path: string; is_dir: boolean }[],
  dir: string,
  existing: string[],
): MoveStep[] {
  const taken = new Set(existing);
  return entries.map((e) => {
    const to = joinPath(dir, e.name);
    let blocked: string | null = null;
    if (e.is_dir && (dir === e.path || dir.startsWith(`${e.path}/`))) {
      blocked = `${e.name} can't go inside itself.`;
    } else if (parentPath(e.path) === dir && kind === "move") {
      blocked = `${e.name} is already in this folder.`;
    }
    // Copying into its own folder always needs a new name: it is its own clash.
    return { name: e.name, from: e.path, to, clash: blocked === null && taken.has(e.name), blocked };
  });
}

/**
 * The steps to run once the user has said what to do about clashes: skipped
 * ones dropped, kept-both ones renamed so they don't collide with each other
 * either. Replace keeps the target path and is passed on as `replace`.
 */
export function resolveClashes(
  steps: MoveStep[],
  choice: ClashChoice,
  dir: string,
  existing: string[],
): { from: string; to: string; replace: boolean; name: string }[] {
  const taken = new Set(existing);
  const out: { from: string; to: string; replace: boolean; name: string }[] = [];
  for (const step of steps) {
    if (step.blocked) continue;
    if (!step.clash) {
      out.push({ from: step.from, to: step.to, replace: false, name: step.name });
      continue;
    }
    if (choice === "skip") continue;
    if (choice === "replace") {
      out.push({ from: step.from, to: step.to, replace: true, name: step.name });
      continue;
    }
    const name = keepBothName(step.name, taken);
    taken.add(name);
    out.push({ from: step.from, to: joinPath(dir, name), replace: false, name });
  }
  return out;
}
