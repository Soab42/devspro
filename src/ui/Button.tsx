import { ButtonHTMLAttributes, forwardRef, ReactNode } from "react";
import type { LucideIcon } from "./icons";
import { Icon } from "./Icon";
import { Spinner } from "./Feedback";
import { useTooltip } from "./Tooltip";
import "./Button.css";

export type ButtonVariant =
  | "primary"
  | "secondary"
  | "ghost"
  | "danger"
  | "danger-solid"
  | "link";
export type ButtonSize = "sm" | "md" | "lg";

interface CommonProps extends Omit<ButtonHTMLAttributes<HTMLButtonElement>, "children"> {
  variant?: ButtonVariant;
  size?: ButtonSize;
  loading?: boolean;
  /** The keyboard shortcut for the same thing, shown in the tooltip: "Ctrl+T". */
  shortcut?: string;
}

export interface ButtonProps extends CommonProps {
  icon?: LucideIcon;
  trailingIcon?: LucideIcon;
  fullWidth?: boolean;
  children?: ReactNode;
  /**
   * Shown on hover and keyboard focus. An icon-only button shows its
   * `aria-label` without being asked (and must have one of the two). A
   * native `title` is taken as the tooltip too, so it never shows twice.
   */
  tooltip?: ReactNode;
}

/**
 * Default variant is "secondary", not "primary". That is deliberate: the old
 * global `button { background: var(--primary) }` made every button on screen
 * shout, which is why nearly every call site had to pass `className="secondary"`
 * to undo it. Emphasis should cost a prop; quiet should be free.
 *
 * Also defaults to type="button" — the HTML default of "submit" caused stray
 * form submissions from buttons that were never meant to submit.
 */
export const Button = forwardRef<HTMLButtonElement, ButtonProps>(function Button(
  {
    variant = "secondary",
    size = "md",
    icon,
    trailingIcon,
    loading = false,
    fullWidth = false,
    disabled,
    className,
    children,
    type,
    tooltip,
    shortcut,
    title,
    ...rest
  },
  ref,
) {
  const text = tooltip ?? title ?? (children ? undefined : rest["aria-label"]);
  const tip = useTooltip(text === undefined || text === null || text === "" ? null : { text, shortcut }, rest);
  const classes = [
    "btn",
    `btn-${variant}`,
    `btn-${size}`,
    fullWidth && "btn-full",
    loading && "btn-loading",
    !children && "btn-icon-only",
    className,
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <>
    <button
      {...rest}
      {...tip.trigger}
      ref={ref}
      type={type ?? "button"}
      className={classes}
      disabled={disabled || loading}
      aria-busy={loading || undefined}
    >
      {/* The spinner occupies the leading icon slot rather than replacing the
          label, so the button keeps its width and the row doesn't reflow. */}
      {loading ? (
        <Spinner size={size === "lg" ? "md" : "sm"} />
      ) : (
        icon && <Icon icon={icon} size={size === "lg" ? "md" : "sm"} />
      )}
      {children && <span className="btn-label">{children}</span>}
      {trailingIcon && !loading && (
        <Icon icon={trailingIcon} size={size === "lg" ? "md" : "sm"} />
      )}
    </button>
    {tip.element}
    </>
  );
});

export interface IconButtonProps extends CommonProps {
  icon: LucideIcon;
  /** Required — becomes both the accessible name and the tooltip. */
  label: string;
  /** False leaves the tooltip off — where the label is already on screen beside it. */
  showTitle?: boolean;
  /** Tooltip text when it should say more than the accessible name. */
  tooltip?: ReactNode;
}

export const IconButton = forwardRef<HTMLButtonElement, IconButtonProps>(function IconButton(
  {
    icon,
    label,
    showTitle = true,
    variant = "ghost",
    size = "md",
    loading = false,
    disabled,
    className,
    type,
    tooltip,
    shortcut,
    title,
    ...rest
  },
  ref,
) {
  const tip = useTooltip(showTitle ? { text: tooltip ?? title ?? label, shortcut } : null, rest);
  const classes = ["btn", `btn-${variant}`, `btn-${size}`, "btn-icon-only", className]
    .filter(Boolean)
    .join(" ");

  return (
    <>
      <button
        {...rest}
        {...tip.trigger}
        ref={ref}
        type={type ?? "button"}
        className={classes}
        disabled={disabled || loading}
        aria-label={label}
        aria-busy={loading || undefined}
      >
        {loading ? <Spinner size="sm" label={label} /> : <Icon icon={icon} size="sm" />}
      </button>
      {tip.element}
    </>
  );
});
