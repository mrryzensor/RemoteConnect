import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  MessageSquare,
  Mic,
  MicOff,
  Minus,
  Phone,
  PhoneOff,
  Send,
  X,
} from "lucide-react";
import {
  DEFAULT_PREFERENCES,
  type ActiveHostSession,
  type ChatMessageItem,
  type UserPreferences,
} from "../types";
import {
  disconnectHostSession,
  getActiveHostSessions,
  getConfig,
  hideWidgetWindow,
  onAgentEvent,
  onPreferencesUpdated,
  resizeWidgetWindow,
  sendHostChat,
  showMainWindow,
  voiceCallControl,
} from "../lib/tauriBridge";

export function HostSessionWidget() {
  const [sessions, setSessions] = useState<ActiveHostSession[]>([]);
  const [everConnected, setEverConnected] = useState(false);
  const [prefs, setPrefs] = useState<UserPreferences>(DEFAULT_PREFERENCES);
  const [deviceName, setDeviceName] = useState("Este equipo");

  // Bidirectional P2P voice call state
  const [voiceState, setVoiceState] = useState<"idle" | "ringing" | "active">("idle");
  const [voiceMuted, setVoiceMuted] = useState(false);
  const [callSeconds, setCallSeconds] = useState(0);

  // Optional P2P chat drawer state
  const [chatOpen, setChatOpen] = useState(false);
  const [chatDirection, setChatDirection] = useState<"up" | "down">("up");
  const [chatMessages, setChatMessages] = useState<ChatMessageItem[]>([]);
  const [chatInput, setChatInput] = useState("");
  const [unreadChat, setUnreadChat] = useState(0);
  const chatOpenRef = useRef(false);
  const chatEndRef = useRef<HTMLDivElement | null>(null);
  const didInitSizeRef = useRef(false);

  useEffect(() => {
    chatOpenRef.current = chatOpen;
    if (chatOpen) setUnreadChat(0);
    if (!didInitSizeRef.current) {
      didInitSizeRef.current = true;
      return;
    }
    const w = prefs.widget_compact ? 310 : 378;
    const h = chatOpen ? 340 : prefs.widget_compact ? 40 : 46;
    void resizeWidgetWindow(w, h).then((dir) => setChatDirection(dir));
  }, [chatOpen, prefs.widget_compact]);

  useEffect(() => {
    chatEndRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [chatMessages, chatOpen]);

  useEffect(() => {
    if (voiceState !== "active") {
      setCallSeconds(0);
      return;
    }
    const id = window.setInterval(() => setCallSeconds((s) => s + 1), 1000);
    return () => window.clearInterval(id);
  }, [voiceState]);

  useEffect(() => {
    document.documentElement.classList.add("widget-transparent");
    document.body.classList.add("widget-transparent");

    void getConfig().then((cfg) => {
      setDeviceName(cfg.device_name || "Este equipo");
      setPrefs({ ...DEFAULT_PREFERENCES, ...(cfg.preferences || {}) });
    });

    void getActiveHostSessions().then((list) => {
      setSessions(list);
      if (list.length > 0) setEverConnected(true);
    });

    let unlistenAgent: (() => void) | undefined;
    let unlistenPrefs: (() => void) | undefined;
    let unlistenOpenChat: (() => void) | undefined;

    void listen("widget-open-chat", () => {
      setChatOpen(true);
    })
      .then((fn) => {
        unlistenOpenChat = fn;
      })
      .catch(() => { });

    void onAgentEvent((ev) => {
      if (ev.event === "session_started") {
        setEverConnected(true);
        setSessions((prev) => [
          ...prev.filter((s) => s.session_id !== ev.session_id),
          { session_id: ev.session_id, viewer_name: ev.viewer_name },
        ]);
      } else if (ev.event === "session_ended") {
        setSessions((prev) => {
          const next = prev.filter((s) => s.session_id !== ev.session_id);
          if (next.length === 0) {
            setVoiceState("idle");
            setVoiceMuted(false);
            setChatOpen(false);
          }
          return next;
        });
      } else if (ev.event === "voice_call_state") {
        setVoiceState(ev.state);
        setVoiceMuted(ev.muted);
      } else if (ev.event === "chat_message") {
        setChatMessages((prev) => [
          ...prev.slice(-80),
          {
            id: `${ev.timestamp}-${Math.random().toString(36).slice(2, 7)}`,
            sender: ev.sender,
            text: ev.text,
            timestamp: ev.timestamp,
            isSelf: false,
          },
        ]);
        if (!chatOpenRef.current) {
          setUnreadChat((n) => n + 1);
        }
      }
    }).then((fn) => {
      unlistenAgent = fn;
    });

    void onPreferencesUpdated((nextPrefs) => {
      setPrefs({ ...DEFAULT_PREFERENCES, ...nextPrefs });
    }).then((fn) => {
      unlistenPrefs = fn;
    });

    return () => {
      unlistenAgent?.();
      unlistenPrefs?.();
      unlistenOpenChat?.();
    };
  }, []);

  const isConnected = sessions.length > 0;
  const current = sessions[0];
  const label = isConnected
    ? sessions.length > 1
      ? `${current.viewer_name} (+${sessions.length - 1})`
      : current.viewer_name
    : everConnected
      ? "Desconectado"
      : "Sin conexión";

  const formatTimer = (secs: number) => {
    const m = String(Math.floor(secs / 60)).padStart(2, "0");
    const s = String(secs % 60).padStart(2, "0");
    return `${m}:${s}`;
  };

  const handleDisconnectAll = () => {
    for (const s of sessions) {
      void disconnectHostSession(s.session_id);
    }
  };

  const handleToggleCall = () => {
    if (!current) return;
    if (voiceState === "active") {
      void voiceCallControl(current.session_id, "end");
    } else {
      void voiceCallControl(current.session_id, "start");
    }
  };

  const handleToggleMic = () => {
    if (!current) return;
    void voiceCallControl(current.session_id, voiceMuted ? "unmute" : "mute");
  };

  const handleSendChat = (e: React.FormEvent) => {
    e.preventDefault();
    const text = chatInput.trim();
    if (!text || !current) return;
    const now = Date.now();
    void sendHostChat(current.session_id, text);
    setChatMessages((prev) => [
      ...prev.slice(-80),
      {
        id: `${now}-self`,
        sender: deviceName,
        text,
        timestamp: now,
        isSelf: true,
      },
    ]);
    setChatInput("");
  };

  const radius = Math.max(0, Math.min(24, prefs.widget_border_radius ?? 12));
  const opacity = Math.max(0.35, Math.min(1, (prefs.widget_opacity ?? 92) / 100));

  const chatPanel = chatOpen && isConnected && (
    <div className={`host-widget-chat ${chatDirection === "up" ? "top" : ""}`}>
      <div className="host-widget-chat-list">
        {chatMessages.length === 0 ? (
          <div className="host-widget-chat-empty">
            Chat cifrado P2P directo con {current?.viewer_name}
          </div>
        ) : (
          chatMessages.map((m) => (
            <div
              key={m.id}
              className={`host-widget-chat-msg ${m.isSelf ? "self" : "remote"}`}
            >
              <div className="host-widget-chat-sender">{m.sender}</div>
              <div>{m.text}</div>
            </div>
          ))
        )}
        <div ref={chatEndRef} />
      </div>
      <form className="host-widget-chat-form" onSubmit={handleSendChat}>
        <input
          type="text"
          value={chatInput}
          onChange={(e) => setChatInput(e.target.value)}
          placeholder="Escribe un mensaje..."
        />
        <button type="submit" title="Enviar">
          <Send size={13} />
        </button>
      </form>
    </div>
  );

  return (
    <div
      className={`host-widget-shell ${prefs.widget_compact ? "compact" : ""}`}
      style={{
        borderRadius: `${radius}px`,
        background: `rgba(15, 23, 42, ${opacity.toFixed(2)})`,
      }}
    >
      {chatDirection === "up" && chatPanel}

      <div className="host-widget-bar" data-tauri-drag-region>
        <div className="host-widget-info" data-tauri-drag-region>
          <span className={`host-widget-dot ${isConnected ? "connected" : "disconnected"}`} />
          <span className="host-widget-text" data-tauri-drag-region title={label}>
            {label}
          </span>
          {voiceState === "active" && (
            <span className="host-widget-call-pill" title="Llamada de voz P2P activa">
              {formatTimer(callSeconds)}
            </span>
          )}
        </div>

        <div className="host-widget-actions">
          <button
            type="button"
            className="host-widget-icon-btn"
            onClick={() => void showMainWindow()}
            title="Abrir RemoteConnect"
            aria-label="Abrir RemoteConnect"
          >
            <img src="/logo.svg" alt="" width={20} height={20} />
          </button>
          {isConnected && (
            <>
              {voiceState === "active" ? (
                <>
                  <button
                    className={`host-widget-icon-btn ${voiceMuted ? "muted" : "active-mic"}`}
                    onClick={handleToggleMic}
                    title={voiceMuted ? "Activar micrófono" : "Silenciar micrófono"}
                  >
                    {voiceMuted ? <MicOff size={13} /> : <Mic size={13} />}
                  </button>
                  <button
                    className="host-widget-icon-btn hangup"
                    onClick={handleToggleCall}
                    title="Colgar llamada de voz"
                  >
                    <PhoneOff size={13} />
                  </button>
                </>
              ) : (
                <button
                  className="host-widget-icon-btn call"
                  onClick={handleToggleCall}
                  title="Iniciar llamada de voz P2P"
                >
                  <Phone size={13} />
                </button>
              )}

              {prefs.widget_show_chat_button && (
                <button
                  className={`host-widget-icon-btn ${chatOpen ? "active" : ""}`}
                  onClick={() => setChatOpen((v) => !v)}
                  title="Chat rápido P2P"
                  style={{ position: "relative" }}
                >
                  <MessageSquare size={13} />
                  {unreadChat > 0 && (
                    <span className="host-widget-unread">{unreadChat}</span>
                  )}
                </button>
              )}

              <button
                className="host-widget-stop"
                onClick={handleDisconnectAll}
                title="Desconectar sesión remota"
              >
                <X size={12} />
                {!prefs.widget_compact && "Desconectar"}
              </button>
            </>
          )}
          <button
            className="host-widget-close"
            onClick={() => void hideWidgetWindow()}
            title="Ocultar widget (la conexión continúa activa; reabrir desde el System Tray)"
          >
            {isConnected ? <Minus size={13} /> : <X size={13} />}
          </button>
        </div>
      </div>

      {chatDirection === "down" && chatPanel}
    </div>
  );
}
