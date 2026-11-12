import { describe, expect, it } from "vitest";
import { keepBothName, planServerMove, resolveClashes } from "./serverMoves";

const file = (path: string) => ({ name: path.split("/").pop()!, path, is_dir: false });
const folder = (path: string) => ({ ...file(path), is_dir: true });

describe("keepBothName", () => {
  it("numbers before the extension, past names already taken", () => {
    expect(keepBothName("report.pdf", new Set(["report.pdf"]))).toBe("report (1).pdf");
    expect(keepBothName("report.pdf", new Set(["report.pdf", "report (1).pdf"]))).toBe("report (2).pdf");
    expect(keepBothName("archive.tar.gz", new Set())).toBe("archive.tar (1).gz");
  });

  it("treats folders and dotfiles as having no extension", () => {
    expect(keepBothName("tools", new Set())).toBe("tools (1)");
    expect(keepBothName(".env", new Set())).toBe(".env (1)");
  });
});

describe("planServerMove", () => {
  it("joins the destination and flags names already there", () => {
    const steps = planServerMove("copy", [file("/srv/a.txt"), file("/srv/b.txt")], "/var/www", ["b.txt"]);
    expect(steps.map((s) => [s.to, s.clash, s.blocked])).toEqual([
      ["/var/www/a.txt", false, null],
      ["/var/www/b.txt", true, null],
    ]);
  });

  it("blocks a folder into itself or its own subtree", () => {
    const [into, under, sibling] = [
      planServerMove("move", [folder("/srv/app")], "/srv/app", [])[0],
      planServerMove("copy", [folder("/srv/app")], "/srv/app/lib", [])[0],
      planServerMove("move", [folder("/srv/app")], "/srv/app2", [])[0],
    ];
    expect(into.blocked).toMatch(/inside itself/);
    expect(under.blocked).toMatch(/inside itself/);
    expect(sibling.blocked).toBeNull();
  });

  it("a move into the folder it is already in does nothing; a copy there clashes with itself", () => {
    expect(planServerMove("move", [file("/srv/a.txt")], "/srv", ["a.txt"])[0].blocked).toMatch(/already in this folder/);
    const copy = planServerMove("copy", [file("/srv/a.txt")], "/srv", ["a.txt"])[0];
    expect(copy.blocked).toBeNull();
    expect(copy.clash).toBe(true);
  });

  it("copes with the root as the destination", () => {
    expect(planServerMove("copy", [file("/srv/a.txt")], "/", [])[0].to).toBe("/a.txt");
  });
});

describe("resolveClashes", () => {
  const steps = planServerMove("copy", [file("/srv/a.txt"), file("/srv/b.txt"), folder("/srv/x")], "/dst", ["a.txt", "x"]);

  it("skip drops the clashing ones", () => {
    expect(resolveClashes(steps, "skip", "/dst", ["a.txt", "x"]).map((s) => s.to)).toEqual(["/dst/b.txt"]);
  });

  it("replace keeps the paths and asks for replacement", () => {
    expect(resolveClashes(steps, "replace", "/dst", ["a.txt", "x"])).toEqual([
      { from: "/srv/a.txt", to: "/dst/a.txt", replace: true, name: "a.txt" },
      { from: "/srv/b.txt", to: "/dst/b.txt", replace: false, name: "b.txt" },
      { from: "/srv/x", to: "/dst/x", replace: true, name: "x" },
    ]);
  });

  it("keep both renames, never onto another kept copy", () => {
    const twice = planServerMove("copy", [file("/one/a.txt"), file("/two/a.txt")], "/dst", ["a.txt"]);
    expect(resolveClashes(twice, "keep-both", "/dst", ["a.txt"]).map((s) => s.to)).toEqual([
      "/dst/a (1).txt",
      "/dst/a (2).txt",
    ]);
  });

  it("never runs a blocked step", () => {
    const blocked = planServerMove("move", [folder("/srv/app")], "/srv/app/lib", []);
    expect(resolveClashes(blocked, "replace", "/srv/app/lib", [])).toEqual([]);
  });
});
