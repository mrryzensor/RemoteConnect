import { useEffect, useState } from "react";
import {
  Bell,
  Check,
  ExternalLink,
  FolderOpen,
  Monitor,
  RotateCcw,
  Server,
  Settings,
  Sliders,
  Video,
  X,
} from "lucide-react";
import {
  DEFAULT_PREFERENCES,
  type AppConfig,
  type ToastPosition,
  type ToastStyle,
  type UserPreferences,
} from "../types";
import { ToastBanner } from "./ToastBanner";
import { LOGO_COLOR_PRESETS } from "../lib/themeAccent";
import {
  createDesktopShortcut,
  getSystemServiceStatus,
  hasDesktopShortcut,
  installSystemService,
  isTauriEnv,
  openFolder,
  relaunchWithUiMode,
  uninstallSystemService,
} from "../lib/tauriBridge";

interface Props {
  config: AppConfig;
  appVersion: string;
  theme: "dark" | "light";
  themeAccent: string;
  autostartEnabled: boolean;
  onToggleTheme: () => void;
  onChangeThemeAccent: (hex: string) => void;
  onToggleAutostart: (next: boolean) => Promise<void>;
  onCheckUpdates: () => Promise<string>;
  onPreviewToast?: (prefs: UserPreferences) => void;
  onSavePreferences: (prefs: UserPreferences) => Promise<void>;
  onSaveServer: (
    serverUrl: string,
    authToken: string | null,
    deviceName: string
  ) => Promise<void>;
  onClose: () => void;
}

type TabId = "general" | "media" | "server";

export function SettingsModal({
  config,
  appVersion,
  theme,
  themeAccent,
  autostartEnabled,
  onToggleTheme,
  onChangeThemeAccent,
  onToggleAutostart,
  onCheckUpdates,
  onPreviewToast,
  onSavePreferences,
  onSaveServer,
  onClose,
}: Props) {
  const initialPrefs: UserPreferences = {
    ...DEFAULT_PREFERENCES,
    ...(config.preferences ?? {}),
  };

  const isAndroid =
    typeof navigator !== "undefined" && /Android/i.test(navigator.userAgent);
  const isDesktopTauri = isTauriEnv() && !isAndroid;

  const [tab, setTab] = useState<TabId>("general");
  const [prefs, setPrefs] = useState<UserPreferences>(initialPrefs);
  const [serverUrl, setServerUrl] = useState(config.server_url);
  const [deviceName, setDeviceName] = useState(config.device_name);
  const [authToken, setAuthToken] = useState(config.auth_token ?? "");
  const [saving, setSaving] = useState(false);
  const [shortcutExists, setShortcutExists] = useState(true);
  const [creatingShortcut, setCreatingShortcut] = useState(false);
  const [svcInstalled, setSvcInstalled] = useState(false);
  const [svcRunning, setSvcRunning] = useState(false);
  const [svcBusy, setSvcBusy] = useState(false);
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [updateMessage, setUpdateMessage] = useState<string | null>(null);

  useEffect(() => {
    if (isDesktopTauri) {
      void hasDesktopShortcut().then(setShortcutExists);
      void getSystemServiceStatus().then(([inst, run]) => {
        setSvcInstalled(inst);
        setSvcRunning(run);
      });
    }
  }, [isDesktopTauri]);

  const handleSave = async () => {
    setSaving(true);
    try {
      await onSavePreferences(prefs);
      const serverChanged =
        serverUrl.trim() !== config.server_url ||
        deviceName.trim() !== config.device_name ||
        (authToken.trim() || null) !== (config.auth_token ?? null);
      if (serverChanged) {
        await onSaveServer(
          serverUrl.trim() || config.server_url,
          authToken.trim() || null,
          deviceName.trim() || config.device_name
        );
      }
      onClose();
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal-card wide" onClick={(e) => e.stopPropagation()}>
        <div className="modal-header">
          <h3>
            <Settings size={18} color="var(--accent)" />
            Configuración
          </h3>
          <button className="icon-btn" onClick={onClose} title="Cerrar">
            <X size={18} />
          </button>
        </div>

        <div className="settings-tabs">
          <button
            className={`settings-tab ${tab === "general" ? "active" : ""}`}
            onClick={() => setTab("general")}
          >
            <Monitor size={14} />
            General y Sistema
          </button>
          <button
            className={`settings-tab ${tab === "media" ? "active" : ""}`}
            onClick={() => setTab("media")}
          >
            <Video size={14} />
            Grabaciones y Video
          </button>
          <button
            className={`settings-tab ${tab === "server" ? "active" : ""}`}
            onClick={() => setTab("server")}
          >
            <Server size={14} />
            Servidor y Red
          </button>
        </div>

        {tab === "general" && (
          <div style={{ display: "flex", flexDirection: "column", gap: 12, minWidth: 0 }}>
            {isDesktopTauri && (
              <>
                <div className="card" style={{ display: "flex", flexDirection: "column", gap: 14 }}>
                  <label className="toggle-row">
                    <div>
                      <strong>Iniciar automáticamente con Windows</strong>
                      <div className="toggle-desc">
                        Se inicia oculto en el System Tray para poder conectarte siempre
                      </div>
                    </div>
                    <span className="switch">
                      <input
                        type="checkbox"
                        checked={autostartEnabled}
                        onChange={(e) => void onToggleAutostart(e.target.checked)}
                      />
                      <span className="switch-slider" />
                    </span>
                  </label>

                  <label className="toggle-row">
                    <div>
                      <strong>Minimizar al System Tray al cerrar (X)</strong>
                      <div className="toggle-desc">
                        Mantiene este equipo disponible en segundo plano al cerrar la ventana
                      </div>
                    </div>
                    <span className="switch">
                      <input
                        type="checkbox"
                        checked={prefs.minimize_to_tray}
                        onChange={(e) =>
                          setPrefs((p) => ({ ...p, minimize_to_tray: e.target.checked }))
                        }
                      />
                      <span className="switch-slider" />
                    </span>
                  </label>

                  <label className="toggle-row">
                    <div>
                      <strong>Mostrar widget flotante al recibir conexión</strong>
                      <div className="toggle-desc">
                        Muestra una barra minimalista cuando otra PC controla este equipo
                      </div>
                    </div>
                    <span className="switch">
                      <input
                        type="checkbox"
                        checked={prefs.show_host_widget}
                        onChange={(e) =>
                          setPrefs((p) => ({ ...p, show_host_widget: e.target.checked }))
                        }
                      />
                      <span className="switch-slider" />
                    </span>
                  </label>

                  {prefs.show_host_widget && (
                    <div
                      style={{
                        display: "flex",
                        flexDirection: "column",
                        gap: 10,
                        padding: "10px 12px",
                        borderRadius: 10,
                        background: "var(--bg-subtle)",
                        border: "1px solid var(--border)",
                      }}
                    >
                      <div style={{ fontSize: 12, fontWeight: 700, color: "var(--text-secondary)" }}>
                        Apariencia del widget flotante
                      </div>

                      <div className="field">
                        <label>
                          Esquinas redondeadas ({prefs.widget_border_radius ?? 12} px)
                        </label>
                        <input
                          type="range"
                          min={0}
                          max={24}
                          step={1}
                          value={prefs.widget_border_radius ?? 12}
                          onChange={(e) =>
                            setPrefs((p) => ({
                              ...p,
                              widget_border_radius: Number(e.target.value),
                            }))
                          }
                        />
                      </div>

                      <div className="field">
                        <label>
                          Opacidad / transparencia ({prefs.widget_opacity ?? 92}%)
                        </label>
                        <input
                          type="range"
                          min={35}
                          max={100}
                          step={1}
                          value={prefs.widget_opacity ?? 92}
                          onChange={(e) =>
                            setPrefs((p) => ({
                              ...p,
                              widget_opacity: Number(e.target.value),
                            }))
                          }
                        />
                      </div>

                      <div className="field">
                        <label>Posición inicial en pantalla</label>
                        <select
                          value={prefs.widget_position || "bottom_right"}
                          onChange={(e) =>
                            setPrefs((p) => ({
                              ...p,
                              widget_position: e.target.value as UserPreferences["widget_position"],
                            }))
                          }
                        >
                          <option value="bottom_right">Abajo a la derecha</option>
                          <option value="bottom_left">Abajo a la izquierda</option>
                          <option value="top_right">Arriba a la derecha</option>
                          <option value="top_left">Arriba a la izquierda</option>
                        </select>
                      </div>

                      <label className="toggle-row">
                        <div>
                          <strong>Modo compacto</strong>
                          <div className="toggle-desc">
                            Muestra solo iconos en el widget flotante
                          </div>
                        </div>
                        <span className="switch">
                          <input
                            type="checkbox"
                            checked={Boolean(prefs.widget_compact)}
                            onChange={(e) =>
                              setPrefs((p) => ({ ...p, widget_compact: e.target.checked }))
                            }
                          />
                          <span className="switch-slider" />
                        </span>
                      </label>

                      <label className="toggle-row">
                        <div>
                          <strong>Mostrar botón de chat rápido</strong>
                          <div className="toggle-desc">
                            Permite abrir el chat P2P directo desde el widget
                          </div>
                        </div>
                        <span className="switch">
                          <input
                            type="checkbox"
                            checked={prefs.widget_show_chat_button ?? true}
                            onChange={(e) =>
                              setPrefs((p) => ({
                                ...p,
                                widget_show_chat_button: e.target.checked,
                              }))
                            }
                          />
                          <span className="switch-slider" />
                        </span>
                      </label>
                    </div>
                  )}
                </div>

                <div className="card" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                  <div className="field">
                    <label>Modo de interfaz de escritorio</label>
                    <div style={{ display: "flex", gap: 8, flexWrap: "wrap", minWidth: 0 }}>
                      <select
                        style={{ flex: "1 1 220px", minWidth: 0, maxWidth: "100%" }}
                        value={prefs.ui_mode}
                        onChange={(e) =>
                          setPrefs((p) => ({
                            ...p,
                            ui_mode: e.target.value as "auto" | "webview" | "native",
                          }))
                        }
                      >
                        <option value="auto">Automático (WebView2 / Nativo Win32)</option>
                        <option value="webview">WebView2 (Interfaz completa)</option>
                        <option value="native">Nativo Win32 (Ultra ligero)</option>
                      </select>
                      <button
                        type="button"
                        className="btn btn-secondary btn-sm"
                        onClick={() => void relaunchWithUiMode(prefs.ui_mode)}
                        title="Guardar modo y reiniciar RemoteConnect ahora"
                      >
                        Aplicar y reiniciar
                      </button>
                    </div>
                    <div className="toggle-desc">
                      Permite alternar entre la interfaz WebView2 y el modo nativo Win32 sin WebView2.
                    </div>
                  </div>
                </div>

                {!shortcutExists ? (
                  <div className="card">
                    <div className="toggle-row">
                      <div>
                        <strong>Acceso directo en el Escritorio</strong>
                        <div className="toggle-desc">
                          No se detectó acceso directo en tu Escritorio; créalo en un clic
                        </div>
                      </div>
                      <button
                        type="button"
                        className="btn btn-primary btn-sm"
                        disabled={creatingShortcut}
                        onClick={async () => {
                          setCreatingShortcut(true);
                          try {
                            await createDesktopShortcut();
                            setShortcutExists(true);
                          } finally {
                            setCreatingShortcut(false);
                          }
                        }}
                      >
                        <ExternalLink size={13} />
                        {creatingShortcut ? "Creando..." : "Crear acceso directo"}
                      </button>
                    </div>
                  </div>
                ) : (
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      gap: 6,
                      fontSize: 12,
                      color: "var(--success-text)",
                      padding: "0 4px",
                    }}
                  >
                    <Check size={14} />
                    Acceso directo en el Escritorio ya configurado
                  </div>
                )}

                <div className="card">
                  <div className="toggle-row">
                    <div>
                      <strong>Servicio de Sistema Windows (Pantalla de bloqueo / UAC)</strong>
                      <div className="toggle-desc">
                        {svcRunning
                          ? "Activo como NT AUTHORITY\\SYSTEM — permite ver y desbloquear la pantalla de login/PIN y ventanas UAC"
                          : "Instala el servicio SYSTEM para poder ver y escribir tu PIN/contraseña en la pantalla de bloqueo de Windows"}
                      </div>
                    </div>
                    <button
                      type="button"
                      className={`btn btn-sm ${svcInstalled ? "btn-secondary" : "btn-primary"}`}
                      disabled={svcBusy}
                      onClick={async () => {
                        setSvcBusy(true);
                        try {
                          if (svcInstalled) {
                            await uninstallSystemService();
                          } else {
                            await installSystemService();
                          }
                          window.setTimeout(() => {
                            void getSystemServiceStatus().then(([inst, run]) => {
                              setSvcInstalled(inst);
                              setSvcRunning(run);
                              setSvcBusy(false);
                            });
                          }, 2200);
                        } catch {
                          setSvcBusy(false);
                        }
                      }}
                    >
                      {svcBusy
                        ? "Aplicando..."
                        : svcInstalled
                          ? "Desinstalar servicio"
                          : "Activar servicio SYSTEM"}
                    </button>
                  </div>
                </div>
              </>
            )}

            <div className="card" style={{ display: "flex", flexDirection: "column", gap: 14 }}>
              <label className="toggle-row">
                <div>
                  <strong>Tema oscuro</strong>
                  <div className="toggle-desc">
                    Alterna entre apariencia oscura y clara
                  </div>
                </div>
                <span className="switch">
                  <input
                    type="checkbox"
                    checked={theme === "dark"}
                    onChange={onToggleTheme}
                  />
                  <span className="switch-slider" />
                </span>
              </label>

              <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                  <div>
                    <strong>Color principal de la aplicación</strong>
                    <div className="toggle-desc">
                      Colores oficiales del logotipo o cualquier color personalizado
                    </div>
                  </div>
                  <span
                    style={{
                      fontFamily: "var(--mono)",
                      fontSize: 12,
                      color: "var(--text-secondary)",
                      padding: "3px 8px",
                      borderRadius: 6,
                      background: "var(--bg-input)",
                      border: "1px solid var(--border)",
                    }}
                  >
                    {(prefs.theme_accent || themeAccent).toUpperCase()}
                  </span>
                </div>

                <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                  {LOGO_COLOR_PRESETS.map((preset) => {
                    const currentHex = (prefs.theme_accent || themeAccent).toUpperCase();
                    const isSelected = currentHex === preset.hex.toUpperCase();
                    return (
                      <button
                        key={preset.id}
                        type="button"
                        onClick={() => {
                          setPrefs((p) => ({ ...p, theme_accent: preset.hex }));
                          onChangeThemeAccent(preset.hex);
                        }}
                        title={`${preset.label} (${preset.hex})`}
                        style={{
                          display: "inline-flex",
                          alignItems: "center",
                          gap: 6,
                          padding: "6px 10px",
                          borderRadius: 9,
                          fontSize: 12,
                          fontWeight: 600,
                          background: isSelected ? "var(--accent-soft)" : "var(--bg-input)",
                          border: isSelected
                            ? "1.5px solid var(--accent)"
                            : "1px solid var(--border)",
                          color: "var(--text-primary)",
                        }}
                      >
                        <span
                          style={{
                            width: 14,
                            height: 14,
                            borderRadius: 999,
                            background: preset.hex,
                            border: "1px solid rgba(255,255,255,0.28)",
                            flexShrink: 0,
                          }}
                        />
                        {preset.label}
                      </button>
                    );
                  })}

                  <label
                    title="Elegir color personalizado"
                    style={{
                      display: "inline-flex",
                      alignItems: "center",
                      gap: 6,
                      padding: "4px 10px",
                      borderRadius: 9,
                      fontSize: 12,
                      fontWeight: 600,
                      cursor: "pointer",
                      background: "var(--bg-input)",
                      border: "1px solid var(--border)",
                      color: "var(--text-primary)",
                    }}
                  >
                    <input
                      type="color"
                      value={(prefs.theme_accent || themeAccent).toUpperCase()}
                      onChange={(e) => {
                        const hex = e.target.value.toUpperCase();
                        setPrefs((p) => ({ ...p, theme_accent: hex }));
                        onChangeThemeAccent(hex);
                      }}
                      style={{
                        width: 20,
                        height: 20,
                        border: "none",
                        padding: 0,
                        background: "transparent",
                        cursor: "pointer",
                      }}
                    />
                    Personalizado
                  </label>
                </div>
              </div>
            </div>

            <div className="card" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                <div>
                  <strong style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                    <Bell size={14} color="var(--accent)" />
                    Notificaciones (Toasts)
                  </strong>
                  <div className="toggle-desc">
                    Personaliza posición, estilo de tarjeta, transparencia, colores y duración
                  </div>
                </div>
                <div style={{ display: "flex", gap: 6 }}>
                  {onPreviewToast && (
                    <button
                      type="button"
                      className="btn btn-primary btn-sm"
                      onClick={() => onPreviewToast(prefs)}
                    >
                      Probar
                    </button>
                  )}
                  <button
                    type="button"
                    className="btn btn-secondary btn-sm"
                    title="Restablecer valores predeterminados de notificaciones"
                    onClick={() =>
                      setPrefs((p) => ({
                        ...p,
                        toast_position: DEFAULT_PREFERENCES.toast_position,
                        toast_opacity: DEFAULT_PREFERENCES.toast_opacity,
                        toast_style: DEFAULT_PREFERENCES.toast_style,
                        toast_bg_color: DEFAULT_PREFERENCES.toast_bg_color,
                        toast_accent_color: DEFAULT_PREFERENCES.toast_accent_color,
                        toast_text_color: DEFAULT_PREFERENCES.toast_text_color,
                        toast_duration_ms: DEFAULT_PREFERENCES.toast_duration_ms,
                      }))
                    }
                  >
                    <RotateCcw size={13} />
                  </button>
                </div>
              </div>

              {/* Live preview */}
              <div
                style={{
                  padding: "14px 12px",
                  borderRadius: 10,
                  background:
                    theme === "dark"
                      ? "radial-gradient(circle at top right, rgba(99,102,241,0.18), rgba(15,23,42,0.72))"
                      : "radial-gradient(circle at top right, rgba(45,57,143,0.12), rgba(226,232,240,0.75))",
                  border: "1px dashed var(--border-strong)",
                  display: "flex",
                  justifyContent: "center",
                }}
              >
                <ToastBanner
                  message="Vista previa: Conexión directa P2P activa"
                  preferences={prefs}
                  theme={theme}
                  preview
                />
              </div>

              <div
                style={{
                  display: "grid",
                  gridTemplateColumns: "repeat(auto-fit, minmax(190px, 1fr))",
                  gap: 10,
                }}
              >
                <div className="field">
                  <label>Posición en pantalla</label>
                  <select
                    value={prefs.toast_position || "top_right"}
                    onChange={(e) =>
                      setPrefs((p) => ({
                        ...p,
                        toast_position: e.target.value as ToastPosition,
                      }))
                    }
                  >
                    <option value="top_right">Arriba a la derecha (predeterminado)</option>
                    <option value="top_left">Arriba a la izquierda</option>
                    <option value="top_center">Arriba al centro</option>
                    <option value="bottom_right">Abajo a la derecha</option>
                    <option value="bottom_left">Abajo a la izquierda</option>
                    <option value="bottom_center">Abajo al centro</option>
                  </select>
                </div>

                <div className="field">
                  <label>Estilo de notificación</label>
                  <select
                    value={prefs.toast_style || "glass"}
                    onChange={(e) =>
                      setPrefs((p) => ({
                        ...p,
                        toast_style: e.target.value as ToastStyle,
                      }))
                    }
                  >
                    <option value="glass">Cristal (Glassmorphism)</option>
                    <option value="solid">Tarjeta sólida</option>
                    <option value="bordered">Borde luminoso</option>
                    <option value="minimal">Cápsula minimalista</option>
                  </select>
                </div>
              </div>

              <div
                style={{
                  display: "grid",
                  gridTemplateColumns: "repeat(auto-fit, minmax(190px, 1fr))",
                  gap: 10,
                }}
              >
                <div className="field">
                  <label>
                    Opacidad / transparencia ({prefs.toast_opacity ?? 92}%)
                  </label>
                  <input
                    type="range"
                    min={25}
                    max={100}
                    step={1}
                    value={prefs.toast_opacity ?? 92}
                    onChange={(e) =>
                      setPrefs((p) => ({
                        ...p,
                        toast_opacity: Number(e.target.value),
                      }))
                    }
                  />
                </div>

                <div className="field">
                  <label>
                    Duración ({((prefs.toast_duration_ms ?? 3500) / 1000).toFixed(1)} s)
                  </label>
                  <input
                    type="range"
                    min={1500}
                    max={15000}
                    step={500}
                    value={prefs.toast_duration_ms ?? 3500}
                    onChange={(e) =>
                      setPrefs((p) => ({
                        ...p,
                        toast_duration_ms: Number(e.target.value),
                      }))
                    }
                  />
                </div>
              </div>

              <div style={{ display: "flex", gap: 8, flexWrap: "wrap", alignItems: "center" }}>
                {(
                  [
                    {
                      key: "toast_bg_color",
                      label: "Fondo",
                      fallback: theme === "light" ? "#FFFFFF" : "#10162B",
                    },
                    {
                      key: "toast_accent_color",
                      label: "Acento",
                      fallback: (prefs.theme_accent || themeAccent || "#2D398F").toUpperCase(),
                    },
                    {
                      key: "toast_text_color",
                      label: "Texto",
                      fallback: theme === "light" ? "#0F172A" : "#F8FAFC",
                    },
                  ] as const
                ).map((item) => {
                  const val = prefs[item.key] || "";
                  return (
                    <div
                      key={item.key}
                      style={{
                        display: "inline-flex",
                        alignItems: "center",
                        gap: 6,
                        padding: "5px 9px",
                        borderRadius: 9,
                        background: "var(--bg-input)",
                        border: "1px solid var(--border)",
                        fontSize: 12,
                      }}
                    >
                      <input
                        type="color"
                        value={val || item.fallback}
                        onChange={(e) =>
                          setPrefs((p) => ({
                            ...p,
                            [item.key]: e.target.value.toUpperCase(),
                          }))
                        }
                        style={{
                          width: 18,
                          height: 18,
                          border: "none",
                          padding: 0,
                          background: "transparent",
                          cursor: "pointer",
                        }}
                      />
                      <span style={{ fontWeight: 600 }}>{item.label}</span>
                      {val ? (
                        <button
                          type="button"
                          onClick={() => setPrefs((p) => ({ ...p, [item.key]: "" }))}
                          title="Volver a color automático"
                          style={{
                            border: "none",
                            background: "transparent",
                            color: "var(--text-muted)",
                            cursor: "pointer",
                            padding: "0 2px",
                            fontSize: 11,
                          }}
                        >
                          Auto
                        </button>
                      ) : (
                        <span style={{ color: "var(--text-muted)", fontSize: 11 }}>Auto</span>
                      )}
                    </div>
                  );
                })}
              </div>
            </div>

            <div className="card" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
              <div className="toggle-row">
                <div>
                  <strong>Versión instalada: v{appVersion}</strong>
                  <div className="toggle-desc">
                    Actualizaciones automáticas activas desde GitHub Releases
                  </div>
                </div>
                <button
                  type="button"
                  className="btn btn-secondary btn-sm"
                  disabled={checkingUpdate}
                  onClick={async () => {
                    setCheckingUpdate(true);
                    setUpdateMessage(null);
                    try {
                      const msg = await onCheckUpdates();
                      setUpdateMessage(msg);
                    } finally {
                      setCheckingUpdate(false);
                    }
                  }}
                >
                  <RotateCcw size={13} />
                  {checkingUpdate ? "Buscando..." : "Buscar actualizaciones"}
                </button>
              </div>
              {updateMessage && (
                <div style={{ fontSize: 12, color: "var(--accent)", fontWeight: 500 }}>
                  {updateMessage}
                </div>
              )}
            </div>
          </div>
        )}

        {tab === "media" && (
          <div style={{ display: "flex", flexDirection: "column", gap: 12, minWidth: 0 }}>
            {isDesktopTauri && (
              <div className="card" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                <div className="field">
                  <label>Carpeta de grabaciones locales (.webm)</label>
                  <div style={{ display: "flex", gap: 8 }}>
                    <input
                      style={{ flex: 1, fontFamily: "JetBrains Mono, monospace", fontSize: 12.5 }}
                      value={prefs.recordings_dir}
                      onChange={(e) =>
                        setPrefs((p) => ({ ...p, recordings_dir: e.target.value }))
                      }
                      placeholder="C:\Users\...\Videos\RemoteConnect"
                    />
                    <button
                      type="button"
                      className="btn btn-secondary btn-sm"
                      onClick={() => void openFolder(prefs.recordings_dir)}
                      title="Abrir carpeta en el Explorador"
                    >
                      <FolderOpen size={14} />
                      Abrir
                    </button>
                    <button
                      type="button"
                      className="icon-btn"
                      onClick={() => setPrefs((p) => ({ ...p, recordings_dir: "" }))}
                      title="Restaurar carpeta predeterminada al guardar"
                    >
                      <RotateCcw size={15} />
                    </button>
                  </div>
                  <div className="toggle-desc">
                    Las grabaciones se guardan únicamente en esta PC (nunca en el servidor).
                  </div>
                </div>
              </div>
            )}

            <div className="card" style={{ display: "flex", flexDirection: "column", gap: 14 }}>
              <div style={{ display: "flex", alignItems: "center", gap: 6, fontSize: 12, fontWeight: 700, color: "var(--text-secondary)" }}>
                <Sliders size={13} />
                Calidad predeterminada al conectar
              </div>

              <div className="settings-quality-grid">
                <div className="field">
                  <label>FPS ({prefs.default_fps})</label>
                  <select
                    value={prefs.default_fps}
                    onChange={(e) =>
                      setPrefs((p) => ({ ...p, default_fps: Number(e.target.value) }))
                    }
                  >
                    <option value={15}>15 FPS (Ahorro)</option>
                    <option value={30}>30 FPS (Equilibrado)</option>
                    <option value={60}>60 FPS (Ultra Fluido)</option>
                  </select>
                </div>

                <div className="field">
                  <label>Bitrate H.264</label>
                  <select
                    value={prefs.default_bitrate_kbps}
                    onChange={(e) =>
                      setPrefs((p) => ({
                        ...p,
                        default_bitrate_kbps: Number(e.target.value),
                      }))
                    }
                  >
                    <option value={1500}>1.5 Mbps</option>
                    <option value={2500}>2.5 Mbps (Equilibrado)</option>
                    <option value={4000}>4.0 Mbps (Alta)</option>
                    <option value={8000}>8.0 Mbps (Muy Alta)</option>
                    <option value={12000}>12.0 Mbps (HD+)</option>
                    <option value={16000}>16.0 Mbps (Ultra LAN)</option>
                  </select>
                </div>

                <div className="field">
                  <label>Escala</label>
                  <select
                    value={Math.round(prefs.default_scale * 100)}
                    onChange={(e) =>
                      setPrefs((p) => ({
                        ...p,
                        default_scale: Number(e.target.value) / 100,
                      }))
                    }
                  >
                    <option value={75}>75%</option>
                    <option value={85}>85%</option>
                    <option value={100}>100% (Nativa)</option>
                  </select>
                </div>
              </div>

              <label className="toggle-row">
                <div>
                  <strong>Iniciar sesiones con audio silenciado</strong>
                  <div className="toggle-desc">
                    Puedes activar el audio en cualquier momento desde la barra del visor
                  </div>
                </div>
                <span className="switch">
                  <input
                    type="checkbox"
                    checked={prefs.mute_audio_on_connect}
                    onChange={(e) =>
                      setPrefs((p) => ({ ...p, mute_audio_on_connect: e.target.checked }))
                    }
                  />
                  <span className="switch-slider" />
                </span>
              </label>

              <div className="field">
                <label>Gesto de clic derecho en Android / táctil</label>
                <select
                  value={prefs.right_click_gesture}
                  onChange={(e) =>
                    setPrefs((p) => ({
                      ...p,
                      right_click_gesture: e.target.value as "long_press" | "two_finger_tap",
                    }))
                  }
                >
                  <option value="long_press">Mantener presionado (predeterminado)</option>
                  <option value="two_finger_tap">Toque rápido con 2 dedos</option>
                </select>
              </div>
            </div>
          </div>
        )}

        {tab === "server" && (
          <div style={{ display: "flex", flexDirection: "column", gap: 12, minWidth: 0 }}>
            <div className="card" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              <div className="field">
                <label>Nombre de este equipo</label>
                <input
                  value={deviceName}
                  onChange={(e) => setDeviceName(e.target.value)}
                  placeholder="Mi-PC-Oficina"
                />
              </div>
              <div className="field">
                <label>URL WebSocket del Servidor</label>
                <input
                  value={serverUrl}
                  onChange={(e) => setServerUrl(e.target.value)}
                  placeholder="wss://remote.2mail.us/ws"
                />
              </div>
              <div className="field">
                <label>Token del servidor (opcional)</label>
                <input
                  type="password"
                  value={authToken}
                  onChange={(e) => setAuthToken(e.target.value)}
                  placeholder="Dejar vacío si el servidor es abierto"
                />
              </div>
            </div>

            <div className="card" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              <div>
                <strong>Túnel VPN / Servidor Relay TURN (opcional)</strong>
                <div className="toggle-desc">
                  Necesario cuando ambos equipos están detrás de VPN comerciales o NAT simétrico estricto
                  que bloquea conexiones UDP directas. También puede distribuirse desde el servidor Rust.
                </div>
              </div>
              <div className="field">
                <label>URLs TURN / TURNS (separadas por coma)</label>
                <input
                  value={prefs.turn_urls}
                  onChange={(e) => setPrefs((p) => ({ ...p, turn_urls: e.target.value }))}
                  placeholder="turn:tu-servidor:3478, turns:tu-servidor:443?transport=tcp"
                />
              </div>
              <div
                style={{
                  display: "grid",
                  gridTemplateColumns: "repeat(auto-fit, minmax(160px, 1fr))",
                  gap: 10,
                }}
              >
                <div className="field">
                  <label>Usuario TURN</label>
                  <input
                    value={prefs.turn_username}
                    onChange={(e) => setPrefs((p) => ({ ...p, turn_username: e.target.value }))}
                    placeholder="usuario"
                  />
                </div>
                <div className="field">
                  <label>Credential / Contraseña TURN</label>
                  <input
                    type="password"
                    value={prefs.turn_credential}
                    onChange={(e) => setPrefs((p) => ({ ...p, turn_credential: e.target.value }))}
                    placeholder="contraseña"
                  />
                </div>
              </div>
              <label className="toggle-row">
                <div>
                  <strong>Forzar modo Relay TURN</strong>
                  <div className="toggle-desc">
                    Usa el servidor TURN para transmitir la sesión. Desactivado: solo conexión directa, sin tráfico de sesión por el servidor.
                  </div>
                </div>
                <span className="switch">
                  <input
                    type="checkbox"
                    checked={prefs.force_turn_relay}
                    onChange={(e) =>
                      setPrefs((p) => ({ ...p, force_turn_relay: e.target.checked }))
                    }
                  />
                  <span className="switch-slider" />
                </span>
              </label>
            </div>
          </div>
        )}

        <div style={{ display: "flex", justifyContent: "flex-end", gap: 10 }}>
          <button className="btn btn-secondary" onClick={onClose}>
            Cancelar
          </button>
          <button className="btn btn-primary" disabled={saving} onClick={() => void handleSave()}>
            {saving ? "Guardando..." : "Guardar configuración"}
          </button>
        </div>
      </div>
    </div>
  );
}
