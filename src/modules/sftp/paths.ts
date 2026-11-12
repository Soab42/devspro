import * as local from "../file-manager/utils";
import * as remote from "../ssh/utils";

/**
 * How a pane reads its paths. The remote pane always speaks POSIX (SFTP
 * paths are `/`-separated whatever the server's OS), while the local pane
 * shows this machine's own paths — `C:\Users\me` on Windows — so each gets
 * the helpers that understand its spelling.
 */
export interface PanePaths {
  splitBreadcrumb: (path: string) => { label: string; path: string }[];
  parentPath: (path: string) => string;
  isRoot: (path: string) => boolean;
}

export const localPaths: PanePaths = {
  splitBreadcrumb: local.splitBreadcrumb,
  parentPath: local.parentPath,
  isRoot: local.isRootPath,
};

export const remotePaths: PanePaths = {
  splitBreadcrumb: remote.splitBreadcrumb,
  parentPath: remote.parentPath,
  isRoot: (path) => path === "/",
};
