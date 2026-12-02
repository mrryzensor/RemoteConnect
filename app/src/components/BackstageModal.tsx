import { useEffect, useRef, useState } from "react";
import {
  Cpu,
  HardDrive,
  Play,
  RefreshCw,
  RotateCw,
  Search,
  Server,
  Square,
  Terminal,
  Thermometer,
  Trash2,
  Wifi,
  X,
} from "lucide-react";
import type { BackstageExecResult, BackstageSysInfo } from "../types";

export interface BackstageTerminalEntry {
  id: string;
  shell: "powershell" | "cmd";
  command: string;
  stdout?: string;
  stderr?: string;
  exitCode?: number;
  running: boolean;
}

interface BackstageModalProps {
  hostName: string;
  sysInfo: BackstageSysInfo | null;
  sysInfoLoading: boolean;
  terminalEntries: BackstageTerminalEntry[];
  actionBanner: { ok: boolean; message: string } | null;
  onExec: (shell: "powershell" | "cmd", command: string) => void;
  onRefreshSysInfo: () => void;
  onKillProcess: (pid: number) => void;
  onServiceAction: (name: string, action: "start" | "stop" | "restart") => void;
  onSaveMacForWol?: (mac: string) => void;
  onClose: () => void;
}

function formatUptime(secs: number): string {
  const d = Math.floor(secs / 86400);
  const h = Math.floor((secs % 86400) / 3600);
  const m = Math.floor((secs % 3600) / 60);
  if (d > 0) return `${d}d ${h}h ${m}m`;
  if (h > 0) return `${h}h ${m}m`;
  return `${m}m`;
}

export function BackstageModal({
  hostName,
  sysInfo,
  sysInfoLoading,
  terminalEntries,
  actionBanner,
  onExec,
  onRefreshSysInfo,
  onKillProcess,
  onServiceAction,
  onSaveMacForWol,
  onClose,
}: BackstageModalProps) {
  const [tab, setTab] = useState<"console" | "system" | "services">("console");
  const [shell, setShell] = useState<"powershell" | "cmd">("powershell");
  const [command, setCommand] = useState("");
  const [history, setHistory] = useState<string[]>([]);
  const [histIdx, setHistIdx] = useState(-1);
  const [procFilter, setProcFilter] = useState("");
  const [svcFilter, setSvcFilter] = useState("");
  const [savedMacToast, setSavedMacToast] = useState<string | null>(null);
  const termEndRef = useRef<HTMLDivElement | null>(null);
  const inputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    onRefreshSysInfo();
  }, []);

  useEffect(() => {
    if (tab === "console") {
      termEndRef.current?.scrollIntoView({ behavior: "smooth" });
      inputRef.current?.focus();
    }
  }, [terminalEntries.length, tab]);

  const submitCommand = (raw?: string) => {
    const cmd = (raw ?? command).trim();
    if (!cmd) return;
    setHistory((prev) => [cmd, ...prev.slice(0, 39)]);
    setHistIdx(-1);
    if (!raw) setCommand("");
    onExec(shell, cmd);
  };

  const ramPct =
    sysInfo && sysInfo.ram_total_mb > 0
      ? Math.min(100, Math.round((sysInfo.ram_used_mb / sysInfo.ram_total_mb) * 100))
      : 0;

  const filteredProcs = (sysInfo?.processes ?? []).filter((p) => {
    if (!procFilter.trim()) return true;
    const q = procFilter.toLowerCase();
    return p.name.toLowerCase().includes(q) || String(p.pid).includes(q);
  });

  const filteredServices = (sysInfo?.services ?? []).filter((s) => {
    if (!svcFilter.trim()) return true;
    const q = svcFilter.toLowerCase();
    return (
      s.name.toLowerCase().includes(q) ||
      s.display_name.toLowerCase().includes(q) ||
      s.status.toLowerCase().includes(q)
    );
  });

  return (
    <div
      className="modal-backdrop"
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="modal backstage-modal">
        <div className="backstage-header">
          <div className="backstage-title-group">
            <Terminal size={18} className="backstage-title-icon" />
            <div>
              <h3>Modo Backstage — {hostName}</h3>
              <p className="muted small">
                Ejecución silenciosa en segundo plano sin mostrar ventanas ni interrumpir al usuario remoto.
              </p>
            </div>
          </div>
          <button className="btn-icon" onClick={onClose} title="Cerrar Backstage">
            <X size={18} />
          </button>
        </div>

        <div className="backstage-tabs">
          <button
            className={`backstage-tab ${tab === "console" ? "active" : ""}`}
            onClick={() => setTab("console")}
          >
            <Terminal size={14} /> Consola PowerShell / CMD
          </button>
          <button
            className={`backstage-tab ${tab === "system" ? "active" : ""}`}
            onClick={() => {
              setTab("system");
              if (!sysInfo) onRefreshSysInfo();
            }}
          >
            <Cpu size={14} /> Sistema & Procesos
          </button>
          <button
            className={`backstage-tab ${tab === "services" ? "active" : ""}`}
            onClick={() => {
              setTab("services");
              if (!sysInfo) onRefreshSysInfo();
            }}
          >
            <Server size={14} /> Servicios Windows
          </button>
          <button
            className="btn btn-ghost btn-xs backstage-refresh-btn"
            onClick={onRefreshSysInfo}
            disabled={sysInfoLoading}
          >
            <RefreshCw size={13} className={sysInfoLoading ? "spin" : ""} />
            {sysInfoLoading ? "Actualizando..." : "Actualizar"}
          </button>
        </div>

        {actionBanner && (
          <div
            className={`backstage-banner ${actionBanner.ok ? "ok" : "err"}`}
          >
            {actionBanner.message}
          </div>
        )}

        {tab === "console" && (
          <div className="backstage-console-wrap">
            <div className="backstage-console-bar">
              <div className="backstage-shell-switch">
                <button
                  className={`btn btn-xs ${shell === "powershell" ? "btn-primary" : "btn-ghost"}`}
                  onClick={() => setShell("powershell")}
                >
                  PowerShell
                </button>
                <button
                  className={`btn btn-xs ${shell === "cmd" ? "btn-primary" : "btn-ghost"}`}
                  onClick={() => setShell("cmd")}
                >
                  CMD
                </button>
              </div>
              <div className="backstage-quick-cmds">
                <button
                  className="btn btn-ghost btn-xs"
                  onClick={() => submitCommand("ipconfig /all")}
                >
                  ipconfig
                </button>
                <button
                  className="btn btn-ghost btn-xs"
                  onClick={() => submitCommand("whoami /all")}
                >
                  whoami
                </button>
                <button
                  className="btn btn-ghost btn-xs"
                  onClick={() => submitCommand("hostname; (Get-CimInstance Win32_OperatingSystem).Caption")}
                >
                  OS Info
                </button>
                <button
                  className="btn btn-ghost btn-xs"
                  onClick={() => submitCommand("bcdedit /deletevalue {current} safeboot")}
                  title="Desactivar Modo Seguro para el próximo reinicio"
                >
                  Salir Modo Seguro
                </button>
              </div>
            </div>

            <div className="backstage-terminal-output">
              {terminalEntries.length === 0 ? (
                <div className="backstage-terminal-empty">
                  Escribe un comando de {shell === "powershell" ? "PowerShell" : "CMD"} abajo. Se ejecutará de forma invisible en el equipo remoto.
                </div>
              ) : (
                terminalEntries.map((entry) => (
                  <div key={entry.id} className="backstage-term-entry">
                    <div className="backstage-term-cmd">
                      <span className="backstage-term-prompt">
                        {entry.shell === "powershell" ? "PS>" : "CMD>"}
                      </span>{" "}
                      {entry.command}
                      {entry.running ? (
                        <span className="backstage-term-running"> ejecutando...</span>
                      ) : (
                        <span
                          className={`backstage-term-code ${entry.exitCode === 0 ? "ok" : "err"}`}
                        >
                          [exit {entry.exitCode ?? 0}]
                        </span>
                      )}
                    </div>
                    {entry.stdout && (
                      <pre className="backstage-term-stdout">{entry.stdout}</pre>
                    )}
                    {entry.stderr && (
                      <pre className="backstage-term-stderr">{entry.stderr}</pre>
                    )}
                  </div>
                ))
              )}
              <div ref={termEndRef} />
            </div>

            <form
              className="backstage-terminal-input-row"
              onSubmit={(e) => {
                e.preventDefault();
                submitCommand();
              }}
            >
              <span className="backstage-term-prompt">
                {shell === "powershell" ? "PS>" : "CMD>"}
              </span>
              <input
                ref={inputRef}
                type="text"
                value={command}
                onChange={(e) => setCommand(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "ArrowUp" && history.length > 0) {
                    e.preventDefault();
                    const next = Math.min(histIdx + 1, history.length - 1);
                    setHistIdx(next);
                    setCommand(history[next]);
                  } else if (e.key === "ArrowDown") {
                    e.preventDefault();
                    if (histIdx <= 0) {
                      setHistIdx(-1);
                      setCommand("");
                    } else {
                      const next = histIdx - 1;
                      setHistIdx(next);
                      setCommand(history[next]);
                    }
                  }
                }}
                placeholder={`Ejecutar comando ${shell === "powershell" ? "PowerShell" : "CMD"}...`}
              />
              <button type="submit" className="btn btn-primary btn-sm">
                Ejecutar
              </button>
            </form>
          </div>
        )}

        {tab === "system" && (
          <div className="backstage-scroll-body">
            {!sysInfo ? (
              <div className="empty-state">
                <p>Consultando telemetría del equipo remoto...</p>
              </div>
            ) : (
              <>
                <div className="backstage-metrics-grid">
                  <div className="backstage-metric-card">
                    <div className="backstage-metric-label">
                      <Cpu size={14} /> CPU
                    </div>
                    <div className="backstage-metric-val">
                      {Math.round(sysInfo.cpu_percent)}%
                    </div>
                    <div className="backstage-bar">
                      <div
                        className="backstage-bar-fill"
                        style={{ width: `${Math.min(100, sysInfo.cpu_percent)}%` }}
                      />
                    </div>
                  </div>
                  <div className="backstage-metric-card">
                    <div className="backstage-metric-label">
                      <Server size={14} /> Memoria RAM
                    </div>
                    <div className="backstage-metric-val">
                      {(sysInfo.ram_used_mb / 1024).toFixed(1)} / {(sysInfo.ram_total_mb / 1024).toFixed(1)} GB
                    </div>
                    <div className="backstage-bar">
                      <div
                        className="backstage-bar-fill"
                        style={{ width: `${ramPct}%` }}
                      />
                    </div>
                  </div>
                  <div className="backstage-metric-card">
                    <div className="backstage-metric-label">
                      <Thermometer size={14} /> Temperatura / Uptime
                    </div>
                    <div className="backstage-metric-val">
                      {sysInfo.temp_c !== null ? `${sysInfo.temp_c.toFixed(1)} °C` : "N/D"}
                    </div>
                    <div className="muted small">
                      Activo: {formatUptime(sysInfo.uptime_secs)}
                    </div>
                  </div>
                </div>

                {sysInfo.disks.length > 0 && (
                  <div className="backstage-section">
                    <div className="backstage-section-title">
                      <HardDrive size={14} /> Discos locales
                    </div>
                    <div className="backstage-disks-row">
                      {sysInfo.disks.map((d) => {
                        const used = Math.max(0, d.total_gb - d.free_gb);
                        const pct = d.total_gb > 0 ? Math.round((used / d.total_gb) * 100) : 0;
                        return (
                          <div key={d.name} className="backstage-disk-chip">
                            <div className="backstage-disk-top">
                              <strong>{d.name}</strong>
                              <span className="muted small">
                                {d.free_gb.toFixed(1)} GB libres / {d.total_gb.toFixed(0)} GB
                              </span>
                            </div>
                            <div className="backstage-bar">
                              <div
                                className="backstage-bar-fill"
                                style={{ width: `${pct}%` }}
                              />
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  </div>
                )}

                {sysInfo.mac_addresses.length > 0 && (
                  <div className="backstage-section">
                    <div className="backstage-section-title">
                      <Wifi size={14} /> Direcciones MAC (Wake-on-LAN)
                    </div>
                    <div className="backstage-macs-row">
                      {sysInfo.mac_addresses.map((mac) => (
                        <div key={mac} className="backstage-mac-chip">
                          <code>{mac}</code>
                          {onSaveMacForWol && (
                            <button
                              className="btn btn-ghost btn-xs"
                              onClick={() => {
                                onSaveMacForWol(mac);
                                setSavedMacToast(mac);
                                setTimeout(() => setSavedMacToast(null), 2500);
                              }}
                            >
                              {savedMacToast === mac ? "Guardada" : "Guardar para WoL"}
                            </button>
                          )}
                        </div>
                      ))}
                    </div>
                  </div>
                )}

                <div className="backstage-section">
                  <div className="backstage-section-header">
                    <span className="backstage-section-title">
                      Procesos activos ({filteredProcs.length})
                    </span>
                    <div className="search-box compact">
                      <Search size={13} />
                      <input
                        type="text"
                        value={procFilter}
                        onChange={(e) => setProcFilter(e.target.value)}
                        placeholder="Filtrar proceso o PID..."
                      />
                    </div>
                  </div>
                  <div className="backstage-table-wrap">
                    <table className="backstage-table">
                      <thead>
                        <tr>
                          <th>PID</th>
                          <th>Proceso</th>
                          <th>RAM</th>
                          <th></th>
                        </tr>
                      </thead>
                      <tbody>
                        {filteredProcs.map((p) => (
                          <tr key={p.pid}>
                            <td className="mono">{p.pid}</td>
                            <td>{p.name}</td>
                            <td className="mono">{p.mem_mb.toFixed(1)} MB</td>
                            <td className="actions-cell">
                              <button
                                className="btn btn-danger-ghost btn-xs"
                                onClick={() => onKillProcess(p.pid)}
                                title={`Terminar ${p.name} (PID ${p.pid})`}
                              >
                                <Trash2 size={12} /> Terminar
                              </button>
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                </div>
              </>
            )}
          </div>
        )}

        {tab === "services" && (
          <div className="backstage-scroll-body">
            <div className="backstage-section-header">
              <span className="backstage-section-title">
                Servicios de Windows ({filteredServices.length})
              </span>
              <div className="search-box compact">
                <Search size={13} />
                <input
                  type="text"
                  value={svcFilter}
                  onChange={(e) => setSvcFilter(e.target.value)}
                  placeholder="Buscar servicio..."
                />
              </div>
            </div>
            <div className="backstage-table-wrap">
              <table className="backstage-table">
                <thead>
                  <tr>
                    <th>Servicio</th>
                    <th>Estado</th>
                    <th>Acciones</th>
                  </tr>
                </thead>
                <tbody>
                  {filteredServices.map((s) => {
                    const running = s.status.toLowerCase() === "running";
                    return (
                      <tr key={s.name}>
                        <td>
                          <div>{s.display_name}</div>
                          <div className="muted small mono">{s.name}</div>
                        </td>
                        <td>
                          <span
                            className={`backstage-svc-badge ${running ? "running" : "stopped"}`}
                          >
                            {s.status}
                          </span>
                        </td>
                        <td className="actions-cell">
                          {!running ? (
                            <button
                              className="btn btn-ghost btn-xs"
                              onClick={() => onServiceAction(s.name, "start")}
                              title="Iniciar servicio"
                            >
                              <Play size={12} /> Iniciar
                            </button>
                          ) : (
                            <>
                              <button
                                className="btn btn-ghost btn-xs"
                                onClick={() => onServiceAction(s.name, "restart")}
                                title="Reiniciar servicio"
                              >
                                <RotateCw size={12} /> Reiniciar
                              </button>
                              <button
                                className="btn btn-danger-ghost btn-xs"
                                onClick={() => onServiceAction(s.name, "stop")}
                                title="Detener servicio"
                              >
                                <Square size={12} /> Detener
                              </button>
                            </>
                          )}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}

export type { BackstageExecResult };
