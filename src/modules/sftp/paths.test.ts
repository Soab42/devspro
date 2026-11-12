import { describe, expect, it } from "vitest";
import { localPaths, remotePaths } from "./paths";

describe("localPaths on Windows", () => {
  const desktop = "C:\\Users\\MD. Talha\\Desktop";

  it("steps up one folder at a time, down to the drive root", () => {
    expect(localPaths.parentPath(desktop)).toBe("C:\\Users\\MD. Talha");
    expect(localPaths.parentPath("C:\\Users\\MD. Talha")).toBe("C:\\Users");
    expect(localPaths.parentPath("C:\\Users")).toBe("C:\\");
    expect(localPaths.parentPath("C:\\")).toBe("C:\\");
  });

  it("makes every segment its own clickable crumb", () => {
    expect(localPaths.splitBreadcrumb(desktop)).toEqual([
      { label: "C:", path: "C:\\" },
      { label: "Users", path: "C:\\Users" },
      { label: "MD. Talha", path: "C:\\Users\\MD. Talha" },
      { label: "Desktop", path: desktop },
    ]);
  });

  it("treats only the drive root as the top", () => {
    expect(localPaths.isRoot("C:\\")).toBe(true);
    expect(localPaths.isRoot("C:\\Users")).toBe(false);
  });
});

describe("localPaths on Unix", () => {
  it("behaves like the POSIX helpers", () => {
    expect(localPaths.parentPath("/home/me/src")).toBe("/home/me");
    expect(localPaths.parentPath("/home")).toBe("/");
    expect(localPaths.splitBreadcrumb("/home/me").map((c) => c.path)).toEqual(["/", "/home", "/home/me"]);
    expect(localPaths.isRoot("/")).toBe(true);
    expect(localPaths.isRoot("/home")).toBe(false);
  });
});

describe("remotePaths", () => {
  it("keeps POSIX behaviour", () => {
    expect(remotePaths.parentPath("/var/log/nginx")).toBe("/var/log");
    expect(remotePaths.parentPath("/var")).toBe("/");
    expect(remotePaths.splitBreadcrumb("/var/log").map((c) => c.label)).toEqual(["/", "var", "log"]);
    expect(remotePaths.isRoot("/")).toBe(true);
    expect(remotePaths.isRoot("/var")).toBe(false);
  });
});
