import type { CSSProperties } from "react";
import { Bell, X } from "lucide-react";
import {
  DEFAULT_PREFERENCES,
  type ToastPosition,
  type ToastStyle,
  type UserPreferences,
} from "../types";

export interface ToastBannerProps {
  message: string;
  preferences?: Partial<UserPreferences>;
  theme?: "dark" | "light";
  preview?: boolean;
  onDismiss?: () => void;
}

function hexToRgb(hex: string): [number, number, number] | null {
  const clean = hex.trim().replace(/^#/, "");
  if (!/^[0-9a-fA-F]{6}$/.test(clean)) return null;
  return [
    parseInt(clean.slice(0, 2), 16),
    parseInt(clean.slice(2, 4), 16),
    parseInt(clean.slice(4, 6), 16),
  ];
}

function autoContrastText(rgb: [number, number, number]): string {
  const lum = (0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2]) / 255;
  return lum > 0.62 ? "#0f172a" : "#f8fafc";
}

export function resolveToastDuration(preferences?: Partial<UserPreferences>): number {
  const raw = Number(preferences?.toast_duration_ms ?? DEFAULT_PREFERENCES.toast_duration_ms);
  if (!Number.isFinite(raw)) return DEFAULT_PREFERENCES.toast_duration_ms;
  return Math.max(1500, Math.min(15000, Math.round(raw)));
}

export function ToastBanner({
  message,
  preferences,
  theme = "dark",
  preview = false,
  onDismiss,
}: ToastBannerProps) {
  const position: ToastPosition =
    preferences?.toast_position ?? DEFAULT_PREFERENCES.toast_position;
  const styleVariant: ToastStyle =
    preferences?.toast_style ?? DEFAULT_PREFERENCES.toast_style;
  const opacityPct = Math.max(
    25,
    Math.min(100, Number(preferences?.toast_opacity ?? DEFAULT_PREFERENCES.toast_opacity))
  );
  const alpha = opacityPct / 100;
  const durationMs = resolveToastDuration(preferences);

  const customBgRgb = preferences?.toast_bg_color ? hexToRgb(preferences.toast_bg_color) : null;
  const defaultBgRgb: [number, number, number] =
    theme === "light" ? [255, 255, 255] : [16, 22, 43];
  const bgRgb = customBgRgb ?? defaultBgRgb;

  // In "glass" mode slightly soften alpha for frosted depth while respecting user slider
  const bgAlpha =
    styleVariant === "glass" ? Math.max(0.22, Math.min(0.96, alpha * 0.88)) : alpha;
  const bgCss = `rgba(${bgRgb[0]}, ${bgRgb[1]}, ${bgRgb[2]}, ${bgAlpha.toFixed(3)})`;

  const accentColor =
    preferences?.toast_accent_color && hexToRgb(preferences.toast_accent_color)
      ? preferences.toast_accent_color
      : "var(--accent)";

  const textColor =
    preferences?.toast_text_color && hexToRgb(preferences.toast_text_color)
      ? preferences.toast_text_color
      : customBgRgb
        ? autoContrastText(customBgRgb)
        : "var(--text-primary)";

  const inlineStyle: CSSProperties = {
    ["--toast-bg" as string]: bgCss,
    ["--toast-accent" as string]: accentColor,
    ["--toast-text" as string]: textColor,
    ["--toast-duration" as string]: `${durationMs}ms`,
  };

  return (
    <div
      className={`toast toast-style-${styleVariant} toast-pos-${position}${preview ? " toast-preview" : ""}`}
      style={inlineStyle}
      role="status"
      aria-live="polite"
      onClick={onDismiss}
      title={onDismiss ? "Clic para cerrar" : undefined}
    >
      {styleVariant !== "minimal" && (
        <span className="toast-icon" aria-hidden="true">
          <Bell size={14} />
        </span>
      )}
      <span className="toast-message">{message}</span>
      {onDismiss && !preview && (
        <button
          type="button"
          className="toast-close"
          onClick={(e) => {
            e.stopPropagation();
            onDismiss();
          }}
          aria-label="Cerrar notificación"
        >
          <X size={13} />
        </button>
      )}
      {!preview && <span className="toast-progress" key={message} />}
    </div>
  );
}
