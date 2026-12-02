/**
 * Material 3 Expressive (M3E) reusable UI primitives mirroring `Components.kt`.
 */
import type { ComponentChildren, JSX } from "preact";
import { useState } from "preact/hooks";
import { MUTE_OPTIONS, type MuteOptionItem } from "../state/models";
import {
  avatarColors,
  findHighlightRanges,
  initial,
  type DeliveryState,
} from "../utils/format";
import { Icon } from "./Icons";

// ---- Avatar ----

export interface AvatarProps {
  name: string;
  url?: string;
  avatarKey: string;
  isGroup?: boolean;
  size?: number;
  hidePrivacy?: boolean;
  onClick?: () => void;
}

export function Avatar({
  name,
  url,
  avatarKey,
  isGroup = false,
  size = 46,
  hidePrivacy = false,
  onClick,
}: AvatarProps) {
  const [failed, setFailed] = useState(false);
  const borderRadius = isGroup ? `${Math.round(size * 0.3)}px` : "50%";
  const colors = avatarColors(avatarKey);

  if (hidePrivacy) {
    return (
      <div
        class="m3-avatar"
        onClick={onClick}
        style={{
          width: `${size}px`,
          height: `${size}px`,
          borderRadius,
          background: "var(--md-surface-container-high)",
          color: "var(--md-on-surface-variant)",
          cursor: onClick ? "pointer" : undefined,
        }}
      >
        <Icon name={isGroup ? "group" : "person"} size={Math.round(size * 0.5)} />
      </div>
    );
  }

  return (
    <div
      class="m3-avatar"
      onClick={onClick}
      style={{
        width: `${size}px`,
        height: `${size}px`,
        borderRadius,
        background: colors.container,
        color: colors.content,
        fontSize: `${Math.round(size * 0.4)}px`,
        cursor: onClick ? "pointer" : undefined,
      }}
    >
      {url && !failed ? (
        <img src={url} alt="" loading="lazy" onError={() => setFailed(true)} />
      ) : isGroup && !name.trim() ? (
        <Icon name="group" size={Math.round(size * 0.5)} color={colors.content} />
      ) : (
        initial(name)
      )}
    </div>
  );
}

// ---- DeliveryIcon (exact SVG check-in-circle geometry from Components.kt) ----

export interface DeliveryIconProps {
  state: DeliveryState;
  tint?: string;
  background?: string;
}

export function DeliveryIcon({
  state,
  tint = "currentColor",
  background = "var(--chat-outgoing)",
}: DeliveryIconProps) {
  if (!state) return null;
  const isDouble = state !== "sent";
  const w = isDouble ? 18 : 12;
  const h = 12;
  const outer = 6;
  const stroke = 1.2;
  const r = outer - stroke / 2;
  const cy = 6;

  const renderCircle = (cx: number, key: string) => {
    const checkD = `M ${cx - r * 0.45} ${cy + r * 0.02} L ${cx - r * 0.12} ${cy + r * 0.36} L ${cx + r * 0.46} ${cy - r * 0.3}`;
    if (state === "read") {
      return (
        <g key={key}>
          <circle cx={cx} cy={cy} r={outer + stroke} fill={background} />
          <circle cx={cx} cy={cy} r={outer} fill={tint} />
          <path
            d={checkD}
            fill="none"
            stroke={background}
            stroke-width={stroke}
            stroke-linecap="round"
            stroke-linejoin="round"
          />
        </g>
      );
    }
    return (
      <g key={key}>
        <circle cx={cx} cy={cy} r={outer + stroke * 0.5} fill={background} />
        <circle cx={cx} cy={cy} r={r} fill="none" stroke={tint} stroke-width={stroke} />
        <path
          d={checkD}
          fill="none"
          stroke={tint}
          stroke-width={stroke}
          stroke-linecap="round"
          stroke-linejoin="round"
        />
      </g>
    );
  };

  return (
    <svg
      width={w}
      height={h}
      viewBox={`0 0 ${w} ${h}`}
      style={{ display: "inline-block", verticalAlign: "middle", flexShrink: 0 }}
      aria-label={state}
    >
      {isDouble ? (
        <>
          {renderCircle(outer, "c1")}
          {renderCircle(w - outer, "c2")}
        </>
      ) : (
        renderCircle(w / 2, "c0")
      )}
    </svg>
  );
}

// ---- CountBadge ----

export function CountBadge({ text, muted = false }: { text: string; muted?: boolean }) {
  return <span class={`m3-count-badge${muted ? " muted" : ""}`}>{text}</span>;
}

// ---- SearchPill ----

export interface SearchPillProps {
  value: string;
  onInput: (value: string) => void;
  placeholder?: string;
  inputRef?: { current: HTMLInputElement | null };
  autoFocus?: boolean;
}

export function SearchPill({
  value,
  onInput,
  placeholder = "Search",
  inputRef,
  autoFocus,
}: SearchPillProps) {
  return (
    <div class="m3-search-pill">
      <Icon name="search" size={18} color="var(--md-on-surface-variant)" />
      <input
        ref={inputRef}
        type="text"
        value={value}
        placeholder={placeholder}
        autoFocus={autoFocus}
        onInput={(e) => onInput((e.target as HTMLInputElement).value)}
      />
      {value && (
        <button
          type="button"
          class="m3-icon-btn"
          style={{ width: "28px", height: "28px" }}
          aria-label="Clear search"
          onClick={() => onInput("")}
        >
          <Icon name="close" size={16} />
        </button>
      )}
    </div>
  );
}

// ---- SectionHeader ----

export function SectionHeader({ text, accent = false }: { text: string; accent?: boolean }) {
  return (
    <div
      class="t-title-sm"
      style={{
        padding: "14px 14px 6px",
        color: accent ? "var(--md-primary)" : "var(--md-on-surface-variant)",
      }}
    >
      {text}
    </div>
  );
}

// ---- ExpressiveSettingsGroup ----

export function ExpressiveSettingsGroup({ children }: { children: ComponentChildren }) {
  return <div class="m3-settings-group">{children}</div>;
}

export interface SettingsRowProps {
  title: string;
  subtitle?: string;
  leading?: ComponentChildren;
  trailing?: ComponentChildren;
  onClick?: () => void;
}

export function SettingsRow({ title, subtitle, leading, trailing, onClick }: SettingsRowProps) {
  return (
    <div
      class={`m3-settings-item${onClick ? " clickable" : ""}`}
      onClick={onClick}
      role={onClick ? "button" : undefined}
      tabIndex={onClick ? 0 : undefined}
      onKeyDown={
        onClick
          ? (e) => {
              if (e.key === "Enter" || e.key === " ") {
                e.preventDefault();
                onClick();
              }
            }
          : undefined
      }
    >
      {leading}
      <div class="m3-settings-item-body">
        <div class="m3-settings-item-title">{title}</div>
        {subtitle && <div class="m3-settings-item-sub">{subtitle}</div>}
      </div>
      {trailing}
    </div>
  );
}

// ---- ConnectedButtonGroup ----

export interface ConnectedOption<T extends string> {
  value: T;
  label: string;
  badge?: number;
}

export function ConnectedButtonGroup<T extends string>({
  options,
  value,
  onChange,
}: {
  options: ConnectedOption<T>[];
  value: T;
  onChange: (val: T) => void;
}) {
  return (
    <div class="m3-connected-group" role="tablist">
      {options.map((opt) => (
        <button
          key={opt.value}
          type="button"
          role="tab"
          aria-selected={value === opt.value}
          class={`m3-connected-btn${value === opt.value ? " selected" : ""}`}
          onClick={() => onChange(opt.value)}
        >
          <span>{opt.label}</span>
          {opt.badge != null && opt.badge > 0 && (
            <span class="t-label-sm" style={{ opacity: 0.85 }}>
              {opt.badge}
            </span>
          )}
        </button>
      ))}
    </div>
  );
}

// ---- ContainedLoadingIndicator ----

export function ContainedLoadingIndicator({ label }: { label?: string }) {
  return (
    <div style={{ display: "flex", flexDirection: "column", alignItems: "center", gap: "14px" }}>
      <div class="m3-loader-contained" role="progressbar" aria-label={label ?? "Loading"}>
        <div class="m3-loader-blob" />
      </div>
      {label && <div class="t-body-lg t-muted">{label}</div>}
    </div>
  );
}

// ---- LinearWavyProgressIndicator ----

export function LinearWavyProgressIndicator({ progress }: { progress: number }) {
  const pct = Math.max(0, Math.min(100, Math.round(progress * 100)));
  return (
    <div
      class="m3-wavy-progress"
      role="progressbar"
      aria-valuenow={pct}
      aria-valuemin={0}
      aria-valuemax={100}
      style={{ background: "var(--md-surface-container-highest)" }}
    >
      <div style={{ width: `${pct}%`, height: "100%", overflow: "hidden" }}>
        <svg
          class="m3-wavy-animated"
          width="600"
          height="10"
          viewBox="0 0 600 10"
          preserveAspectRatio="none"
        >
          <path
            d="M 0 5 Q 6 1 12 5 T 24 5 T 36 5 T 48 5 T 60 5 T 72 5 T 84 5 T 96 5 T 108 5 T 120 5 T 132 5 T 144 5 T 156 5 T 168 5 T 180 5 T 192 5 T 204 5 T 216 5 T 228 5 T 240 5 T 252 5 T 264 5 T 276 5 T 288 5 T 300 5 T 312 5 T 324 5 T 336 5 T 348 5 T 360 5 T 372 5 T 384 5 T 396 5 T 408 5 T 420 5 T 432 5 T 444 5 T 456 5 T 468 5 T 480 5 T 492 5 T 504 5 T 516 5 T 528 5 T 540 5 T 552 5 T 564 5 T 576 5 T 588 5 T 600 5"
            fill="none"
            stroke="var(--md-primary)"
            stroke-width="3.2"
            stroke-linecap="round"
          />
        </svg>
      </div>
    </div>
  );
}

// ---- HorizontalFloatingToolbar ----

export function HorizontalFloatingToolbar({
  children,
  class: cls,
}: {
  children: ComponentChildren;
  class?: string;
}) {
  return <div class={`floating-toolbar ${cls ?? ""}`}>{children}</div>;
}

// ---- Cookie9Sided (M3E Hero Scallop Shape) ----

function buildScallopPath(lobes: number, rOuter: number, rInner: number): string {
  const cx = 50;
  const cy = 50;
  const steps = lobes * 12;
  const pts: string[] = [];
  for (let i = 0; i <= steps; i++) {
    const theta = (i / steps) * Math.PI * 2 - Math.PI / 2;
    const r = rInner + ((rOuter - rInner) * (1 + Math.cos(theta * lobes))) / 2;
    const x = cx + Math.cos(theta) * r;
    const y = cy + Math.sin(theta) * r;
    pts.push(`${i === 0 ? "M" : "L"}${x.toFixed(2)},${y.toFixed(2)}`);
  }
  return `${pts.join(" ")}Z`;
}

const COOKIE_9_PATH = buildScallopPath(9, 48, 39);
const SOFT_BURST_PATH = buildScallopPath(10, 49, 36);

export function Cookie9Sided({
  size = 132,
  bg = "var(--md-primary-container)",
  color = "var(--md-on-primary-container)",
  children,
}: {
  size?: number;
  bg?: string;
  color?: string;
  children?: ComponentChildren;
}) {
  return (
    <div
      style={{
        position: "relative",
        width: `${size}px`,
        height: `${size}px`,
        display: "inline-flex",
        alignItems: "center",
        justifyContent: "center",
        color,
      }}
    >
      <svg
        width={size}
        height={size}
        viewBox="0 0 100 100"
        style={{ position: "absolute", inset: 0 }}
        aria-hidden="true"
      >
        <path d={COOKIE_9_PATH} fill={bg} />
      </svg>
      <div style={{ position: "relative", zIndex: 1, display: "flex" }}>{children}</div>
    </div>
  );
}

// ---- FourXBadge (Salmon-pink SoftBurst sticker from Components.kt) ----

export function FourXBadge({
  size = 84,
  compact = false,
  style,
}: {
  size?: number;
  compact?: boolean;
  style?: JSX.CSSProperties;
}) {
  return (
    <div
      style={{
        position: "relative",
        width: `${size}px`,
        height: `${size}px`,
        display: "inline-flex",
        alignItems: "center",
        justifyContent: "center",
        transform: "rotate(-8deg)",
        color: "#1F1114",
        filter: compact ? undefined : "drop-shadow(0 4px 8px rgba(0,0,0,0.22))",
        ...style,
      }}
    >
      <svg
        width={size}
        height={size}
        viewBox="0 0 100 100"
        style={{ position: "absolute", inset: 0 }}
        aria-hidden="true"
      >
        <path d={SOFT_BURST_PATH} fill="#FF9EA8" />
      </svg>
      <span
        style={{
          position: "relative",
          zIndex: 1,
          fontWeight: 800,
          fontSize: compact ? "11px" : "15px",
          lineHeight: compact ? "12px" : "17px",
          textAlign: "center",
          whiteSpace: "pre-line",
        }}
      >
        {compact ? "4x!" : "4x\nfaster!"}
      </span>
    </div>
  );
}

// ---- M3Switch ----

export function M3Switch({
  checked,
  onChange,
  disabled = false,
  label,
}: {
  checked: boolean;
  onChange: (next: boolean) => void;
  disabled?: boolean;
  label?: string;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      class="m3-switch"
      onClick={(e) => {
        e.stopPropagation();
        if (!disabled) onChange(!checked);
      }}
    >
      <span class="m3-switch-thumb">
        {checked && <Icon name="check" size={14} color="var(--md-primary)" />}
      </span>
    </button>
  );
}

// ---- M3Dialog ----

export function M3Dialog({
  title,
  onClose,
  wide = false,
  actions,
  children,
}: {
  title: string;
  onClose: () => void;
  wide?: boolean;
  actions?: ComponentChildren;
  children: ComponentChildren;
}) {
  return (
    <div
      class="m3-backdrop"
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div class={`m3-dialog${wide ? " wide" : ""}`} role="dialog" aria-modal="true">
        <div class="m3-dialog-header">
          <div class="t-title-lg">{title}</div>
          <button type="button" class="m3-icon-btn" aria-label="Close" onClick={onClose}>
            <Icon name="close" size={20} />
          </button>
        </div>
        <div class="m3-dialog-body">{children}</div>
        {actions && <div class="m3-dialog-actions">{actions}</div>}
      </div>
    </div>
  );
}

// ---- M3Snackbar ----

export function M3Snackbar({
  message,
  actionLabel,
  onAction,
  onDismiss,
}: {
  message: string;
  actionLabel?: string;
  onAction?: () => void;
  onDismiss: () => void;
}) {
  return (
    <div class="m3-snackbar" role="status">
      <span style={{ flex: 1 }}>{message}</span>
      {actionLabel && onAction && (
        <button
          type="button"
          class="m3-snackbar-action"
          onClick={() => {
            onAction();
            onDismiss();
          }}
        >
          {actionLabel}
        </button>
      )}
    </div>
  );
}

// ---- MuteDialog & DeleteConversationDialog ----

export function MuteDialog({
  onClose,
  onPick,
}: {
  onClose: () => void;
  onPick: (option: MuteOptionItem["apiValue"]) => void;
}) {
  const [choice, setChoice] = useState<MuteOptionItem["apiValue"]>("1h");
  return (
    <M3Dialog
      title="Mute notifications"
      onClose={onClose}
      actions={
        <>
          <button type="button" class="m3-btn m3-btn-text" onClick={onClose}>
            Cancel
          </button>
          <button type="button" class="m3-btn m3-btn-filled" onClick={() => onPick(choice)}>
            Mute
          </button>
        </>
      }
    >
      <div style={{ display: "flex", flexDirection: "column", gap: "8px" }}>
        {MUTE_OPTIONS.map((opt) => (
          <label
            key={opt.apiValue}
            style={{
              display: "flex",
              alignItems: "center",
              gap: "12px",
              padding: "10px 12px",
              borderRadius: "14px",
              cursor: "pointer",
              background:
                choice === opt.apiValue ? "var(--md-secondary-container)" : "transparent",
            }}
          >
            <input
              type="radio"
              name="mute_opt"
              checked={choice === opt.apiValue}
              onChange={() => setChoice(opt.apiValue)}
            />
            <span class="t-body-lg">{opt.label}</span>
          </label>
        ))}
      </div>
    </M3Dialog>
  );
}

export function DeleteConversationDialog({
  onClose,
  onConfirm,
}: {
  onClose: () => void;
  onConfirm: () => void;
}) {
  return (
    <M3Dialog
      title="Delete conversation?"
      onClose={onClose}
      actions={
        <>
          <button type="button" class="m3-btn m3-btn-text" onClick={onClose}>
            Cancel
          </button>
          <button type="button" class="m3-btn m3-btn-danger" onClick={onConfirm}>
            Delete
          </button>
        </>
      }
    >
      <p class="t-body-md t-muted" style={{ margin: 0 }}>
        The chat history is deleted for you. Others in the chat still see it.
      </p>
    </M3Dialog>
  );
}

// ---- HighlightText ----

export function HighlightText({ text, query }: { text: string; query: string }) {
  if (!query.trim()) return <>{text}</>;
  const ranges = findHighlightRanges(text, query);
  if (ranges.length === 0) return <>{text}</>;
  const nodes: ComponentChildren[] = [];
  let cursor = 0;
  for (let i = 0; i < ranges.length; i++) {
    const r = ranges[i];
    if (r.start > cursor) nodes.push(text.slice(cursor, r.start));
    nodes.push(
      <mark key={i} class="search-hl">
        {text.slice(r.start, r.end)}
      </mark>,
    );
    cursor = r.end;
  }
  if (cursor < text.length) nodes.push(text.slice(cursor));
  return <>{nodes}</>;
}
