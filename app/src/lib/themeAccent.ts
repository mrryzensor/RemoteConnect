export interface LogoColorPreset {
  id: string;
  label: string;
  hex: string;
}

/** Colores primarios oficiales tomados directamente del logo de RemoteConnect. */
export const LOGO_COLOR_PRESETS: LogoColorPreset[] = [
  { id: "azul_marino", label: "Azul marino", hex: "#2D398F" },
  { id: "celeste", label: "Celeste", hex: "#44C2B7" },
  { id: "morado", label: "Morado", hex: "#7A39CB" },
  { id: "naranja", label: "Naranja", hex: "#F15E3D" },
  { id: "mostaza", label: "Mostaza", hex: "#F7C430" },
];

export const DEFAULT_THEME_ACCENT = "#2D398F";

function normalizeHex(input: string): string {
  const clean = (input || "").trim();
  return /^#[0-9a-fA-F]{6}$/.test(clean) ? clean.toUpperCase() : DEFAULT_THEME_ACCENT;
}

function hexToRgb(hex: string): [number, number, number] {
  const h = normalizeHex(hex).slice(1);
  return [
    parseInt(h.slice(0, 2), 16),
    parseInt(h.slice(2, 4), 16),
    parseInt(h.slice(4, 6), 16),
  ];
}

function mixRgb(
  rgb: [number, number, number],
  target: [number, number, number],
  ratio: number
): [number, number, number] {
  return [
    Math.round(rgb[0] + (target[0] - rgb[0]) * ratio),
    Math.round(rgb[1] + (target[1] - rgb[1]) * ratio),
    Math.round(rgb[2] + (target[2] - rgb[2]) * ratio),
  ];
}

function toCssRgb([r, g, b]: [number, number, number]): string {
  return `rgb(${r}, ${g}, ${b})`;
}

/** Aplica el color primario elegido a las variables CSS sin usar degradados. */
export function applyAccentTheme(hexInput: string, mode: "dark" | "light"): string {
  const hex = normalizeHex(hexInput);
  const rgb = hexToRgb(hex);
  const lum = (0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2]) / 255;

  // Texto legible sobre botones primarios con el color exacto elegido
  const btnFg = lum > 0.62 ? "#0F172A" : "#FFFFFF";

  // En modo oscuro, si el color elegido es muy oscuro (ej. Azul marino #2D398F),
  // aclaramos solo --accent para textos/IDs/bordes manteniendo --accent-strong fiel al color.
  let uiAccent = rgb;
  if (mode === "dark" && lum < 0.36) {
    uiAccent = mixRgb(rgb, [255, 255, 255], 0.42);
  } else if (mode === "light" && lum > 0.68) {
    // En modo claro, oscurecemos levemente colores muy claros (ej. Mostaza) al usarlos como texto
    uiAccent = mixRgb(rgb, [15, 23, 42], 0.32);
  }

  const rootStyle = document.documentElement.style;
  rootStyle.setProperty("--accent", toCssRgb(uiAccent));
  rootStyle.setProperty("--accent-strong", hex);
  rootStyle.setProperty("--accent-indigo", hex);
  rootStyle.setProperty("--accent-gradient", hex);
  rootStyle.setProperty("--border-focus", toCssRgb(uiAccent));
  rootStyle.setProperty("--btn-primary-fg", btnFg);
  rootStyle.setProperty(
    "--accent-soft",
    `rgba(${uiAccent[0]}, ${uiAccent[1]}, ${uiAccent[2]}, ${mode === "dark" ? 0.16 : 0.12})`
  );
  rootStyle.setProperty(
    "--shadow-accent",
    `0 8px 20px rgba(${rgb[0]}, ${rgb[1]}, ${rgb[2]}, ${mode === "dark" ? 0.34 : 0.24})`
  );

  return hex;
}
