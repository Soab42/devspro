import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { Button, IconButton } from "./Button";
import { Tooltip, placeTooltip } from "./Tooltip";
import { Trash2 } from "./icons";

beforeEach(() => {
  cleanup();
  vi.useFakeTimers();
});
afterEach(() => vi.useRealTimers());

const hover = (el: HTMLElement) => {
  fireEvent.mouseEnter(el);
  act(() => {
    vi.advanceTimersByTime(450);
  });
};

describe("placeTooltip", () => {
  const anchor = { top: 100, bottom: 120, left: 200, width: 40 };

  it("sits centred below its control", () => {
    expect(placeTooltip(anchor, 100, 24, 1200, 800)).toEqual({ top: 126, left: 170 });
  });

  it("goes above when there is no room below", () => {
    expect(placeTooltip({ ...anchor, top: 770, bottom: 790 }, 100, 24, 1200, 800).top).toBe(740);
  });

  it("never crosses the window's edges", () => {
    expect(placeTooltip({ ...anchor, left: 0, width: 10 }, 100, 24, 1200, 800).left).toBe(8);
    expect(placeTooltip({ ...anchor, left: 1190, width: 10 }, 100, 24, 1200, 800).left).toBe(1092);
  });
});

describe("IconButton", () => {
  it("shows its label after a short hover, as the button's description", () => {
    render(<IconButton icon={Trash2} label="Delete this file" />);
    const button = screen.getByRole("button", { name: "Delete this file" });
    expect(button.getAttribute("title")).toBeNull();

    fireEvent.mouseEnter(button);
    expect(screen.queryByRole("tooltip")).toBeNull();
    hover(button);
    const tip = screen.getByRole("tooltip");
    expect(tip.textContent).toBe("Delete this file");
    expect(button.getAttribute("aria-describedby")).toBe(tip.id);

    fireEvent.mouseLeave(button);
    expect(screen.queryByRole("tooltip")).toBeNull();
  });

  it("shows a shortcut beside the text", () => {
    render(<IconButton icon={Trash2} label="New terminal" shortcut="Ctrl+T" />);
    hover(screen.getByRole("button"));
    expect(screen.getByRole("tooltip").textContent).toBe("New terminalCtrl+T");
  });

  it("goes on Escape and when pressed", () => {
    render(<IconButton icon={Trash2} label="Delete" />);
    const button = screen.getByRole("button");
    hover(button);
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("tooltip")).toBeNull();
    hover(button);
    fireEvent.pointerDown(button);
    expect(screen.queryByRole("tooltip")).toBeNull();
  });

  it("can be left off", () => {
    render(<IconButton icon={Trash2} label="Delete" showTitle={false} />);
    hover(screen.getByRole("button"));
    expect(screen.queryByRole("tooltip")).toBeNull();
  });

  it("still calls the caller's own hover handlers", () => {
    const onMouseEnter = vi.fn();
    render(<IconButton icon={Trash2} label="Delete" onMouseEnter={onMouseEnter} />);
    hover(screen.getByRole("button"));
    expect(onMouseEnter).toHaveBeenCalled();
  });
});

describe("Button", () => {
  it("shows an icon-only button's aria-label", () => {
    render(<Button icon={Trash2} aria-label="Remove the row" />);
    hover(screen.getByRole("button"));
    expect(screen.getByRole("tooltip").textContent).toBe("Remove the row");
  });

  it("takes a native title as its tooltip, so it never shows twice", () => {
    render(<Button title="Opens the release notes">Notes</Button>);
    const button = screen.getByRole("button", { name: "Notes" });
    expect(button.getAttribute("title")).toBeNull();
    hover(button);
    expect(screen.getByRole("tooltip").textContent).toBe("Opens the release notes");
  });

  it("has none when labelled and not asked", () => {
    render(<Button>Save</Button>);
    hover(screen.getByRole("button"));
    expect(screen.queryByRole("tooltip")).toBeNull();
  });
});

describe("Tooltip", () => {
  it("wraps any element and keeps its own ref and handlers", () => {
    const ref = { current: null as HTMLButtonElement | null };
    const onFocus = vi.fn();
    render(
      <Tooltip content="Drag to resize">
        <button type="button" ref={ref} onFocus={onFocus}>
          tab
        </button>
      </Tooltip>,
    );
    expect(ref.current).toBe(screen.getByRole("button"));
    hover(screen.getByRole("button"));
    expect(screen.getByRole("tooltip").textContent).toBe("Drag to resize");
    fireEvent.focus(screen.getByRole("button"));
    expect(onFocus).toHaveBeenCalled();
  });

  it("does nothing without content", () => {
    render(
      <Tooltip content={undefined}>
        <button type="button">tab</button>
      </Tooltip>,
    );
    hover(screen.getByRole("button"));
    expect(screen.queryByRole("tooltip")).toBeNull();
  });
});
