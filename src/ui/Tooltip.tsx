import {
  cloneElement,
  FocusEvent,
  isValidElement,
  MouseEvent,
  PointerEvent,
  ReactElement,
  ReactNode,
  Ref,
  RefCallback,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import "./Tooltip.css";

/** Long enough not to flash while the pointer crosses a toolbar, short enough to be there when wanted. */
const SHOW_DELAY_MS = 400;
/** Space kept between the tooltip and the window's edge. */
const EDGE = 8;
const GAP = 6;

export interface TooltipContent {
  /** What the control does. Say what happens for anything destructive. */
  text: ReactNode;
  /** The keyboard shortcut for the same thing, shown after the text: "Ctrl+T". */
  shortcut?: string;
}

/** Handlers to spread on the trigger; each calls the trigger's own one too. */
export interface TooltipTriggerProps<E extends HTMLElement = HTMLElement> {
  onMouseEnter: (e: MouseEvent<E>) => void;
  onMouseLeave: (e: MouseEvent<E>) => void;
  onFocus: (e: FocusEvent<E>) => void;
  onBlur: (e: FocusEvent<E>) => void;
  onPointerDown: (e: PointerEvent<E>) => void;
  "aria-describedby"?: string;
}

type Own<E extends HTMLElement = HTMLElement> = Partial<
  Pick<TooltipTriggerProps<E>, "onMouseEnter" | "onMouseLeave" | "onFocus" | "onBlur" | "onPointerDown">
> & {
  "aria-describedby"?: string;
};

/**
 * A styled tooltip for a control: on hover after a short delay, at once on
 * keyboard focus, gone on Escape, blur, pointer-leave or press. Placed below
 * the control, or above when there is no room, and kept inside the window.
 * It is the control's description (`aria-describedby`), never its name — the
 * name stays the label or `aria-label`, so screen readers read both.
 *
 * Rendered in a portal: tooltips sit on toolbars inside scrolling, clipped
 * containers.
 */
type Rect = Pick<DOMRect, "top" | "bottom" | "left" | "width">;

export function useTooltip<E extends HTMLElement = HTMLElement>(
  content: TooltipContent | null,
  own: Own<E> = {},
  /** Place it at the pointer rather than under the element: for a long, thin resize handle. */
  { atPointer = false }: { atPointer?: boolean } = {},
) {
  const id = useId();
  const [anchor, setAnchor] = useState<Rect | null>(null);
  const [open, setOpen] = useState(false);
  const timer = useRef<number | null>(null);

  const clear = () => {
    if (timer.current !== null) window.clearTimeout(timer.current);
    timer.current = null;
  };
  const hide = useCallback(() => {
    clear();
    setOpen(false);
  }, []);

  useEffect(() => clear, []);
  useEffect(() => {
    if (!open) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") hide();
    };
    window.addEventListener("keydown", onKey, true);
    window.addEventListener("scroll", hide, true);
    return () => {
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener("scroll", hide, true);
    };
  }, [open, hide]);

  const enabled = content !== null && content.text !== "" && content.text !== undefined;

  const trigger: TooltipTriggerProps<E> = {
    onMouseEnter: (e) => {
      own.onMouseEnter?.(e);
      if (!enabled) return;
      const rect: Rect = atPointer
        ? { top: e.clientY - 8, bottom: e.clientY + 8, left: e.clientX, width: 0 }
        : e.currentTarget.getBoundingClientRect();
      clear();
      timer.current = window.setTimeout(() => {
        setAnchor(rect);
        setOpen(true);
      }, SHOW_DELAY_MS);
    },
    onMouseLeave: (e) => {
      own.onMouseLeave?.(e);
      hide();
    },
    onFocus: (e) => {
      own.onFocus?.(e);
      // Keyboard focus only: a click focuses the button too, and the tooltip
      // would then cover what the click opened.
      if (!enabled || !e.currentTarget.matches(":focus-visible")) return;
      clear();
      setAnchor(e.currentTarget.getBoundingClientRect());
      setOpen(true);
    },
    onBlur: (e) => {
      own.onBlur?.(e);
      hide();
    },
    onPointerDown: (e) => {
      own.onPointerDown?.(e);
      hide();
    },
    "aria-describedby": [own["aria-describedby"], enabled && open ? id : undefined].filter(Boolean).join(" ") || undefined,
  };

  const element = enabled && open && anchor ? <TooltipBubble id={id} anchor={anchor} content={content!} /> : null;
  return { trigger, element };
}

function TooltipBubble({ id, anchor, content }: { id: string; anchor: Rect; content: TooltipContent }) {
  const bubble = useRef<HTMLDivElement>(null);
  const [position, setPosition] = useState<{ top: number; left: number } | null>(null);

  useLayoutEffect(() => {
    const el = bubble.current;
    if (!el) return;
    setPosition(placeTooltip(anchor, el.offsetWidth, el.offsetHeight, window.innerWidth, window.innerHeight));
  }, [anchor, content]);

  return createPortal(
    <div
      ref={bubble}
      id={id}
      role="tooltip"
      className={`tooltip${position ? " tooltip-shown" : ""}`}
      style={position ? { top: position.top, left: position.left } : undefined}
    >
      <span className="tooltip-text">{content.text}</span>
      {content.shortcut && <kbd className="tooltip-kbd">{content.shortcut}</kbd>}
    </div>,
    document.body,
  );
}

/**
 * Below the anchor and centred on it; above when it wouldn't fit below; and
 * slid sideways so it never crosses the window's edge.
 */
export function placeTooltip(
  anchor: Rect,
  width: number,
  height: number,
  viewportWidth: number,
  viewportHeight: number,
): { top: number; left: number } {
  const below = anchor.bottom + GAP;
  const top = below + height + EDGE > viewportHeight ? Math.max(EDGE, anchor.top - GAP - height) : below;
  const centred = anchor.left + anchor.width / 2 - width / 2;
  const left = Math.min(Math.max(EDGE, centred), Math.max(EDGE, viewportWidth - width - EDGE));
  return { top: Math.round(top), left: Math.round(left) };
}

function mergeRefs<T>(...refs: Array<Ref<T> | undefined>): RefCallback<T> {
  return (value) => {
    for (const ref of refs) {
      if (typeof ref === "function") ref(value);
      else if (ref) (ref as { current: T | null }).current = value;
    }
  };
}

/**
 * Adds a tooltip to one element that isn't a Button — a tab, a segment, a
 * resize handle. `Button` and `IconButton` take `tooltip` themselves.
 */
export function Tooltip({
  content,
  shortcut,
  atPointer,
  children,
}: {
  content: ReactNode;
  shortcut?: string;
  /** At the pointer, not under the element: for resize handles. */
  atPointer?: boolean;
  children: ReactElement;
}) {
  const props = (isValidElement(children) ? children.props : {}) as Own & { ref?: Ref<HTMLElement> };
  const { trigger, element } = useTooltip(
    content === null || content === undefined ? null : { text: content, shortcut },
    props,
    { atPointer },
  );
  return (
    <>
      {cloneElement(children as ReactElement<Record<string, unknown>>, { ...trigger, ref: mergeRefs(props.ref) })}
      {element}
    </>
  );
}
