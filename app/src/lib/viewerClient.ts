import {
  DEFAULT_PERMISSIONS,
  type BackstageExecResult,
  type BackstageSysInfo,
  type ClipboardFileInfo,
  type CursorShape,
  type DisplayInfo,
  type FileEntry,
  type IceServerConfig,
  type LocalTransferEntry,
  type SessionPermissions,
  type TransferProgress,
} from "../types";
import { base64ToBytes, bytesToBase64, E2eKeyPair, E2eSession } from "./crypto";
import {
  closeLocalFileReader,
  getLocalIpv4s,
  isTauriEnv,
  readLocalFileChunk,
  writeDownloadChunk,
} from "./tauriBridge";

const PACKET_VIDEO_JPEG = 0x01;
const PACKET_AUDIO_PCM16 = 0x02;
const PACKET_VIDEO_H264 = 0x04;
const PACKET_VOICE_PCM = 0x05;
const PACKET_VOICE_OPUS = 0x06;
const PACKET_AUDIO_OPUS = 0x07;
const INPUT_PKT_MOUSE_MOVE = 0x10;
const INPUT_PKT_READY_ACK = 0x11;

export interface ViewerCallbacks {
  onStatus: (
    status: "connecting" | "waiting_approval" | "connected" | "disconnected",
    detail?: string
  ) => void;
  onSessionReady: (info: {
    sessionId: string;
    hostName: string;
    displays: DisplayInfo[];
    permissions: SessionPermissions;
  }) => void;
  onVideoFrame: (frame: VideoFrame) => void;
  onBitmapFrame?: (bitmap: ImageBitmap, width: number, height: number) => void;
  onDecoderError?: (message: string) => void;
  onTransportChange?: (mode: "p2p" | "relay" | "unknown" | "connecting", isLan?: boolean) => void;
  onMetrics: (metrics: { rttMs?: number; bytesReceived?: number }) => void;
  onClipboard: (text: string) => void;
  onClipboardFiles: (files: ClipboardFileInfo[]) => void;
  onFileList: (data: {
    currentPath: string;
    parentPath: string | null;
    entries: FileEntry[];
    error: string | null;
  }) => void;
  onFileDownloadComplete: (fileName: string, blob: Blob) => void;
  onFileSavedToLocal?: (savedPath: string, label: string) => void;
  shouldCopyDownloadToClipboard?: (label: string) => boolean;
  onFileStatus: (ok: boolean, message: string) => void;
  onTransferProgress?: (progress: TransferProgress | null) => void;
  onVoiceCallControl?: (action: string) => void;
  onChatMessage?: (msg: { sender: string; text: string; timestamp: number }) => void;
  onPrivacyScreenState?: (enabled: boolean) => void;
  onCursorShape?: (shape: CursorShape) => void;
  onBackstageExecResult?: (res: BackstageExecResult) => void;
  onBackstageSysInfo?: (info: BackstageSysInfo) => void;
  onBackstageActionResult?: (ok: boolean, message: string) => void;
}

interface PendingDownload {
  fileName: string;
  totalSize: number;
  chunks: Uint8Array[];
  received: number;
}

export class RemoteViewerClient {
  private ws: WebSocket | null = null;
  private e2e: E2eSession | null = null;
  private sessionId: string | null = null;
  private keyPair: E2eKeyPair | null = null;
  private downloads = new Map<string, PendingDownload>();
  private downloadWriteQueue: Promise<void> = Promise.resolve();
  private downloadProgress = new Map<
    string,
    {
      label: string;
      startedAt: number;
      transferredBytes: number;
      totalBytes: number;
      totalFiles: number;
      fileIndex: number;
      lastReportMs: number;
    }
  >();
  private transferCancelled = false;
  private pingTimer: number | null = null;
  private wsKeepaliveTimer: number | null = null;
  private reconnectTimer: number | null = null;
  private manualDisconnect = false;
  private reconnectAttempts = 0;
  private lastConnectParams: {
    serverUrl: string;
    targetDeviceId: string;
    viewerName: string;
    pin?: string;
    authToken?: string | null;
    turnUrls?: string;
    turnUsername?: string;
    turnCredential?: string;
    forceTurnRelay?: boolean;
  } | null = null;
  private serverIceServers: IceServerConfig[] = [];

  // WebCodecs hardware-accelerated H.264 decoder
  private videoDecoder: VideoDecoder | null = null;
  private awaitingKeyframe = true;
  private forceSoftwareDecoder = false;
  private lastVideoW = 0;
  private lastVideoH = 0;
  private lastH264InputMs = 0;
  private lastDecodedOutputMs = 0;
  private decodedFrameCount = 0;
  private p2pMediaOpenMs = 0;
  private firstFrameWatchdogTimer: number | null = null;
  private p2pNegotiationTimer: number | null = null;
  private p2pDiagTimer: number | null = null;
  private p2pRetryCount = 0;
  private diagLocalHost = 0;
  private diagLocalSrflx = 0;
  private diagLocalRelay = 0;
  private diagRemoteHost = 0;
  private diagRemoteSrflx = 0;
  private diagRemoteRelay = 0;
  private diagLanIps: string[] = [];
  private diagLocalHostAddrs = new Set<string>();
  private diagRemoteHostAddrs = new Set<string>();

  // Ordered signaling queue for WebRTC handshake messages
  private sendQueue: Promise<void> = Promise.resolve();

  // Strictly Direct WebRTC P2P DataChannels (zero server relay)
  private pendingStreamConfig: Record<string, unknown> | null = null;
  private rtcPc: RTCPeerConnection | null = null;
  private rtcControlDc: RTCDataChannel | null = null;
  private rtcMediaDc: RTCDataChannel | null = null;
  private rtcInputDc: RTCDataChannel | null = null;
  private p2pControlReady = false;
  private p2pMediaReady = false;
  private p2pInputReady = false;
  private mouseMoveBuf = new ArrayBuffer(9);
  private mouseMoveView = new DataView(this.mouseMoveBuf);
  private rtcRemoteDescSet = false;
  private pendingRemoteIce: RTCIceCandidateInit[] = [];
  private p2pChunks = new Map<
    number,
    { total: number; received: number; parts: Array<Uint8Array | null> }
  >();

  // WebAudio playback engine
  private audioCtx: AudioContext | null = null;
  private audioRecordDest: MediaStreamAudioDestinationNode | null = null;
  private nextAudioTime = 0;
  private audioMuted = false;

  // Dedicated low-latency playback for bidirectional P2P voice calls (unaffected by anti-echo system mute)
  private voiceAudioCtx: AudioContext | null = null;
  private nextVoiceTime = 0;
  private lastVoicePlaybackMs = 0;
  private voiceActive = false;

  // WebCodecs Opus audio/voice decoders (~10x lower bandwidth than raw PCM)
  private sysOpusDecoder: AudioDecoder | null = null;
  private sysOpusCfg = "";
  private sysOpusTsUs = 0;
  private voiceOpusDecoder: AudioDecoder | null = null;
  private voiceOpusCfg = "";
  private voiceOpusTsUs = 0;

  constructor(private readonly cb: ViewerCallbacks) {}

  getAudioStream(): MediaStream | null {
    return this.audioRecordDest?.stream ?? null;
  }

  setAudioMuted(muted: boolean) {
    this.audioMuted = muted;
  }

  resumeAudio() {
    if (this.voiceActive || this.audioMuted) return;
    if (this.audioCtx && this.audioCtx.state === "suspended") {
      this.audioCtx.resume().catch(() => {});
    }
  }

  private async initVideoDecoder() {
    this.closeVideoDecoder();
    if (typeof VideoDecoder === "undefined") {
      this.cb.onStatus(
        "disconnected",
        "Este navegador no soporta WebCodecs H.264. Usa Edge, Chrome o la app de escritorio."
      );
      return;
    }

    // Probe supported Annex-B H.264 configs (hardware first unless fallback triggered)
    const hwCandidates: Array<VideoDecoderConfig & { avc?: { format: "annexb" | "avc" } }> = [
      {
        codec: "avc1.42E033",
        avc: { format: "annexb" },
        hardwareAcceleration: "prefer-hardware",
        optimizeForLatency: true,
      },
      {
        codec: "avc1.420033",
        avc: { format: "annexb" },
        hardwareAcceleration: "prefer-hardware",
        optimizeForLatency: true,
      },
    ];
    const swCandidates: Array<VideoDecoderConfig & { avc?: { format: "annexb" | "avc" } }> = [
      {
        codec: "avc1.42E02A",
        avc: { format: "annexb" },
        hardwareAcceleration: "prefer-software",
        optimizeForLatency: true,
      },
      {
        codec: "avc1.42001F",
        avc: { format: "annexb" },
        hardwareAcceleration: "prefer-software",
        optimizeForLatency: true,
      },
    ];
    const candidates = this.forceSoftwareDecoder
      ? swCandidates
      : [...hwCandidates, ...swCandidates];

    let chosen: VideoDecoderConfig | null = null;
    for (const cfg of candidates) {
      try {
        const res = await VideoDecoder.isConfigSupported(cfg);
        if (res.supported) {
          chosen = cfg;
          break;
        }
      } catch {
        // try next candidate
      }
    }

    if (!chosen) {
      chosen = {
        codec: "avc1.42001F",
        optimizeForLatency: true,
      };
    }

    const decoder = new VideoDecoder({
      output: (frame: VideoFrame) => {
        this.lastDecodedOutputMs = performance.now();
        this.decodedFrameCount++;
        if (this.firstFrameWatchdogTimer !== null) {
          window.clearInterval(this.firstFrameWatchdogTimer);
          this.firstFrameWatchdogTimer = null;
        }
        this.cb.onVideoFrame(frame);
      },
      error: (err) => {
        console.warn("WebCodecs VideoDecoder error, falling back to software:", err);
        this.forceSoftwareDecoder = true;
        this.cb.onDecoderError?.(`VideoDecoder fallback SW: ${String(err)}`);
        this.awaitingKeyframe = true;
        void this.initVideoDecoder().then(() => this.requestKeyframe());
      },
    });

    decoder.configure(chosen);
    this.videoDecoder = decoder;
    this.awaitingKeyframe = true;
    this.lastH264InputMs = 0;
    this.lastDecodedOutputMs = 0;
    this.decodedFrameCount = 0;
  }

  private closeVideoDecoder() {
    if (this.videoDecoder) {
      try {
        if (this.videoDecoder.state !== "closed") {
          this.videoDecoder.close();
        }
      } catch {
        // ignore
      }
      this.videoDecoder = null;
    }
    this.awaitingKeyframe = true;
  }

  async connect(params: {
    serverUrl: string;
    targetDeviceId: string;
    viewerName: string;
    pin?: string;
    authToken?: string | null;
    turnUrls?: string;
    turnUsername?: string;
    turnCredential?: string;
    forceTurnRelay?: boolean;
  }): Promise<void> {
    this.cleanupConnectionOnly();
    this.manualDisconnect = false;
    this.lastConnectParams = params;
    this.cb.onStatus("connecting", "Conectando con el equipo remoto...");

    this.keyPair = await E2eKeyPair.generate();

    const ws = new WebSocket(params.serverUrl);
    this.ws = ws;

    ws.onopen = () => {
      const cleanPin = params.pin?.trim() ? params.pin.trim() : null;
      if (cleanPin) {
        this.cb.onStatus("connecting", "Verificando PIN/contraseña...");
      } else {
        this.cb.onStatus("waiting_approval", "Esperando respuesta del equipo remoto...");
      }
      ws.send(
        JSON.stringify({
          type: "connect_request",
          target_device_id: params.targetDeviceId,
          viewer_name: params.viewerName,
          pin: cleanPin,
          public_key: this.keyPair!.publicKeyB64,
          auth_token: params.authToken || null,
        })
      );

      // Measure RTT ping every 2.5 seconds (uses P2P control channel when active)
      this.pingTimer = window.setInterval(() => {
        if (this.p2pControlReady && this.rtcControlDc?.readyState === "open") {
          try {
            this.rtcControlDc.send(
              JSON.stringify({ kind: "p2p_ping", timestamp: Date.now() })
            );
            // Keyframe & decoder-stall watchdog:
            // 1. If still awaiting initial IDR keyframe, re-request it.
            // 2. If H.264 chunks are arriving but hardware VideoDecoder stopped producing output
            //    frames for >2.2s (cold-start MediaCodec wedge), auto-reset to software decoder!
            if (this.p2pMediaReady) {
              const nowPerf = performance.now();
              if (
                !this.awaitingKeyframe &&
                this.lastH264InputMs > 0 &&
                this.lastH264InputMs - this.lastDecodedOutputMs > 2200 &&
                nowPerf - this.lastDecodedOutputMs > 2200
              ) {
                console.warn("VideoDecoder stalled on first connect — resetting to software decoder");
                this.forceSoftwareDecoder = true;
                this.awaitingKeyframe = true;
                this.lastH264InputMs = 0;
                void this.initVideoDecoder().then(() => this.requestKeyframe());
              } else if (this.awaitingKeyframe) {
                this.requestKeyframe();
              }
            }
            return;
          } catch {
            // ignore
          }
        }
      }, 2500);

      // Dedicated WebSocket keepalive every 15s so Cloudflare/proxies NEVER drop the
      // signaling socket for idle timeout while traffic flows over direct WebRTC P2P!
      this.wsKeepaliveTimer = window.setInterval(() => {
        if (this.ws && this.ws.readyState === WebSocket.OPEN) {
          this.ws.send(JSON.stringify({ type: "ping", timestamp: Date.now() }));
        }
      }, 15000);
    };

    ws.onmessage = (event) => {
      if (typeof event.data === "string") {
        void this.handleTextMessage(event.data);
      }
    };

    ws.onerror = () => {
      // onclose handles reconnect or final disconnect
    };

    ws.onclose = () => {
      if (this.ws === ws) {
        this.ws = null;
        this.e2e = null;
        this.closeP2p();
        this.closeVideoDecoder();
        if (this.pingTimer !== null) {
          window.clearInterval(this.pingTimer);
          this.pingTimer = null;
        }
        if (this.wsKeepaliveTimer !== null) {
          window.clearInterval(this.wsKeepaliveTimer);
          this.wsKeepaliveTimer = null;
        }
        if (!this.manualDisconnect && this.lastConnectParams && this.reconnectAttempts < 4) {
          this.reconnectAttempts++;
          const delayMs = this.reconnectAttempts * 1500;
          this.cb.onStatus(
            "connecting",
            `Reconectando automáticamente (intento ${this.reconnectAttempts}/4)...`
          );
          const paramsCopy = this.lastConnectParams;
          this.reconnectTimer = window.setTimeout(() => {
            this.reconnectTimer = null;
            if (!this.manualDisconnect) {
              void this.connect(paramsCopy);
            }
          }, delayMs);
        } else {
          this.cb.onStatus("disconnected", "Sesión finalizada");
        }
      }
    };
  }

  private cleanupConnectionOnly() {
    if (this.reconnectTimer !== null) {
      window.clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
    if (this.pingTimer !== null) {
      window.clearInterval(this.pingTimer);
      this.pingTimer = null;
    }
    if (this.wsKeepaliveTimer !== null) {
      window.clearInterval(this.wsKeepaliveTimer);
      this.wsKeepaliveTimer = null;
    }
    if (this.firstFrameWatchdogTimer !== null) {
      window.clearInterval(this.firstFrameWatchdogTimer);
      this.firstFrameWatchdogTimer = null;
    }
    if (this.p2pNegotiationTimer !== null) {
      window.clearTimeout(this.p2pNegotiationTimer);
      this.p2pNegotiationTimer = null;
    }
    if (this.p2pDiagTimer !== null) {
      window.clearInterval(this.p2pDiagTimer);
      this.p2pDiagTimer = null;
    }
    this.p2pRetryCount = 0;
    this.lastH264InputMs = 0;
    this.lastDecodedOutputMs = 0;
    this.decodedFrameCount = 0;
    this.p2pMediaOpenMs = 0;
    if (this.ws) {
      const old = this.ws;
      this.ws = null;
      old.close();
    }
    this.closeP2p();
    this.closeVideoDecoder();
    if (this.audioCtx) {
      this.audioCtx.close().catch(() => {});
      this.audioCtx = null;
      this.audioRecordDest = null;
    }
    this.nextAudioTime = 0;
    this.e2e = null;
    this.sessionId = null;
    this.downloads.clear();
  }

  disconnect(reason?: string) {
    this.manualDisconnect = true;
    this.reconnectAttempts = 0;
    if (this.ws && this.ws.readyState === WebSocket.OPEN && this.sessionId) {
      this.ws.send(
        JSON.stringify({
          type: "disconnect",
          session_id: this.sessionId,
          reason: reason ?? "Viewer closed session",
        })
      );
    }
    this.cleanupConnectionOnly();
  }

  private async handleTextMessage(raw: string) {
    let msg: Record<string, unknown>;
    try {
      msg = JSON.parse(raw);
    } catch {
      return;
    }

    switch (msg.type) {
      case "pong": {
        // Keep displaying direct P2P RTT when P2P control channel is active
        if (!this.p2pControlReady) {
          const sentTs = Number(msg.timestamp || 0);
          if (sentTs > 0) {
            this.cb.onMetrics({ rttMs: Math.max(1, Date.now() - sentTs) });
          }
        }
        break;
      }

      case "session_ready": {
        const accepted = Boolean(msg.accepted);
        if (!accepted) {
          this.manualDisconnect = true;
          this.cb.onStatus(
            "disconnected",
            (msg.reason as string) || "Conexión rechazada por el equipo remoto"
          );
          this.disconnect();
          return;
        }
        this.reconnectAttempts = 0;
        const sessionId = msg.session_id as string;
        const hostPub = msg.host_public_key as string;
        if (!this.keyPair || !hostPub) {
          this.cb.onStatus("disconnected", "Error al iniciar la sesión segura");
          this.disconnect();
          return;
        }
        this.sessionId = sessionId;
        this.serverIceServers = Array.isArray(msg.ice_servers)
          ? (msg.ice_servers as IceServerConfig[])
          : [];
        this.e2e = await this.keyPair.deriveSession(hostPub, sessionId);
        await this.initVideoDecoder();
        // Always negotiate direct WebRTC P2P — server is used strictly for registration & signaling
        void this.startP2pNegotiation();

        const permissions: SessionPermissions =
          (msg.permissions as SessionPermissions) || { ...DEFAULT_PERMISSIONS };
        this.cb.onStatus("connecting", "Estableciendo túnel P2P directo...");
        this.cb.onSessionReady({
          sessionId,
          hostName: (msg.host_name as string) || "Equipo Remoto",
          displays: (msg.displays as DisplayInfo[]) || [],
          permissions,
        });
        break;
      }

      case "encrypted_relay": {
        if (!this.e2e || !msg.payload) return;
        try {
          const inner = await this.e2e.decryptJson<Record<string, unknown>>(
            msg.payload as string
          );
          const kind = inner.kind as string;
          // Accept WebRTC signaling + E2E admin/file/clipboard fallback responses over WebSocket
          if (
            kind === "rtc_offer" ||
            kind === "rtc_answer" ||
            kind === "rtc_ice_candidate" ||
            kind === "backstage_sys_info" ||
            kind === "backstage_exec_result" ||
            kind === "backstage_action_result" ||
            kind === "privacy_screen_state" ||
            kind === "file_list_response" ||
            kind === "file_chunk" ||
            kind === "file_transfer_status" ||
            kind === "clipboard_sync" ||
            kind === "clipboard_files_available"
          ) {
            this.handleSessionMessage(inner);
          }
        } catch (err) {
          console.error("Failed to decrypt E2E signaling message:", err);
        }
        break;
      }

      case "disconnect": {
        this.manualDisconnect = true;
        this.cb.onStatus(
          "disconnected",
          (msg.reason as string) || "El equipo remoto cerró la sesión"
        );
        this.disconnect();
        break;
      }

      case "error": {
        this.manualDisconnect = true;
        this.cb.onStatus(
          "disconnected",
          (msg.message as string) || "Error del servidor"
        );
        this.disconnect();
        break;
      }
    }
  }

  private closeP2p() {
    this.closeOpusCodecs();
    if (this.p2pNegotiationTimer !== null) {
      window.clearTimeout(this.p2pNegotiationTimer);
      this.p2pNegotiationTimer = null;
    }
    if (this.p2pDiagTimer !== null) {
      window.clearInterval(this.p2pDiagTimer);
      this.p2pDiagTimer = null;
    }
    this.diagLocalHost = 0;
    this.diagLocalSrflx = 0;
    this.diagLocalRelay = 0;
    this.diagLocalHostAddrs.clear();
    this.diagRemoteHostAddrs.clear();
    this.diagRemoteHost = 0;
    this.diagRemoteSrflx = 0;
    this.diagRemoteRelay = 0;
    this.diagLanIps = [];
    const wasP2p = this.p2pMediaReady || this.p2pControlReady;
    this.p2pControlReady = false;
    this.p2pMediaReady = false;
    this.p2pInputReady = false;
    this.rtcRemoteDescSet = false;
    this.pendingRemoteIce = [];
    this.p2pChunks.clear();
    if (this.rtcInputDc) {
      try {
        this.rtcInputDc.close();
      } catch {
        // ignore
      }
      this.rtcInputDc = null;
    }
    if (this.rtcControlDc) {
      try {
        this.rtcControlDc.close();
      } catch {
        // ignore
      }
      this.rtcControlDc = null;
    }
    if (this.rtcMediaDc) {
      try {
        this.rtcMediaDc.close();
      } catch {
        // ignore
      }
      this.rtcMediaDc = null;
    }
    if (this.rtcPc) {
      try {
        this.rtcPc.close();
      } catch {
        // ignore
      }
      this.rtcPc = null;
    }
    if (wasP2p) {
      this.cb.onTransportChange?.("connecting");
    }
  }

  private buildRtcConfiguration(): { config: RTCConfiguration; hasTurn: boolean } {
    const iceServers: RTCIceServer[] = [
      {
        urls: [
          "stun:stun.cloudflare.com:3478",
          "stun:stun.l.google.com:19302",
        ],
      },
    ];
    let hasTurn = false;

    const pushIceEntry = (
      urls: string[],
      username?: string | null,
      credential?: string | null
    ) => {
      const stunUrls: string[] = [];
      const turnUrls: string[] = [];
      for (const raw of urls) {
        const u = raw.trim();
        if (!u) continue;
        const lower = u.toLowerCase();
        if (lower.startsWith("stun:") || lower.startsWith("stuns:")) {
          stunUrls.push(u);
        } else if (lower.startsWith("turn:") || lower.startsWith("turns:")) {
          turnUrls.push(u);
        }
      }
      if (stunUrls.length > 0) {
        iceServers.push({ urls: stunUrls });
      }
      const user = (username ?? "").trim();
      const cred = (credential ?? "").trim();
      if (turnUrls.length > 0 && user && cred) {
        hasTurn = true;
        // Include TURN servers as automatic fallback under `iceTransportPolicy: "all"`.
        // Direct LAN (`host`) and P2P (`srflx`) candidates are always preferred first;
        // TURN relay is only selected when direct UDP hole-punching is blocked (e.g. VPN / symmetric NAT).
        iceServers.push({
          urls: turnUrls,
          username: user,
          credential: cred,
        });
      }
    };

    const customTurnRaw = this.lastConnectParams?.turnUrls ?? "";
    if (customTurnRaw.trim()) {
      const parsed = customTurnRaw
        .split(/[,;\n]+/)
        .map((s) => s.trim())
        .filter(Boolean);
      if (parsed.length > 0) {
        pushIceEntry(
          parsed,
          this.lastConnectParams?.turnUsername,
          this.lastConnectParams?.turnCredential
        );
      }
    }

    for (const srv of this.serverIceServers) {
      if (Array.isArray(srv.urls) && srv.urls.length > 0) {
        pushIceEntry(srv.urls, srv.username, srv.credential);
      }
    }

    const forceRelay =
      Boolean(this.lastConnectParams?.forceTurnRelay) ||
      (hasTurn && this.p2pRetryCount >= 2);
    if (Boolean(this.lastConnectParams?.forceTurnRelay) && !hasTurn) {
      throw new Error("TURN está activado pero no hay un servidor con credenciales válidas.");
    }

    return {
      hasTurn,
      config: {
        iceServers,
        iceTransportPolicy: forceRelay ? "relay" : "all",
        iceCandidatePoolSize: 2,
      },
    };
  }

  private async startP2pNegotiation() {
    if (typeof RTCPeerConnection === "undefined") return;
    this.closeP2p();

    try {
      const localLanIpv4s = await getLocalIpv4s();
      if (this.manualDisconnect || !this.ws || this.ws.readyState !== WebSocket.OPEN) return;
      this.diagLanIps = localLanIpv4s;
      const { config, hasTurn } = this.buildRtcConfiguration();
      const pc = new RTCPeerConnection(config);
      this.rtcPc = pc;

      // Strictly buffer local ICE candidates until `rtc_offer` has been queued/sent
      // so the remote host NEVER receives ICE candidates before the SDP offer.
      let offerQueued = false;
      const bufferedLocalIce: Array<{
        candidate: string;
        sdp_mid: string | null;
        sdp_mline_index: number | null;
      }> = [];
      const sentCandidates = new Set<string>();

      const emitLocalCandidate = (
        candidate: string,
        sdpMid: string | null,
        sdpMLineIndex: number | null
      ) => {
        if (!candidate || sentCandidates.has(candidate)) return;
        sentCandidates.add(candidate);
        if (candidate.includes(" typ host")) {
          this.diagLocalHost++;
          const fields = candidate.split(/\s+/);
          if (fields.length >= 6) this.diagLocalHostAddrs.add(`${fields[4]}:${fields[5]}`);
        }
        else if (candidate.includes(" typ srflx")) this.diagLocalSrflx++;
        else if (candidate.includes(" typ relay")) this.diagLocalRelay++;
        const payload = {
          candidate,
          sdp_mid: sdpMid,
          sdp_mline_index: sdpMLineIndex,
        };
        if (offerQueued) {
          void this.sendEncryptedViaWs({ kind: "rtc_ice_candidate", ...payload });
        } else {
          bufferedLocalIce.push(payload);
        }
      };

      pc.onicecandidate = (ev) => {
        if (this.rtcPc !== pc) return;
        if (ev.candidate && ev.candidate.candidate) {
          const raw = ev.candidate.candidate;
          const sdpMid = ev.candidate.sdpMid ?? null;
          const sdpMLineIndex = ev.candidate.sdpMLineIndex ?? null;
          const parts = raw.split(/\s+/);

          // Skip IPv6 candidates so the IPv4-only Rust host never wastes ICE checks on IPv6.
          if (parts.length >= 6 && parts[4].includes(":")) {
            return;
          }

          // If Chromium/Android WebView obfuscated our LAN IP behind a `.local` mDNS hostname,
          // also emit companion real-LAN-IPv4 host candidates on the exact same UDP port so
          // same-Wi-Fi hosts connect in <5ms even when mDNS or router NAT hairpinning fails!
          if (localLanIpv4s.length > 0 && raw.includes(".local")) {
            // Format: candidate:<foundation> <component> <proto> <priority> <addr> <port> typ <type> ...
            if (
              parts.length >= 8 &&
              parts[2].toLowerCase() === "udp" &&
              parts[4].toLowerCase().endsWith(".local") &&
              parts[6] === "typ" &&
              parts[7] === "host"
            ) {
              const port = Number(parts[5]);
              if (Number.isFinite(port) && port > 0 && port !== 9) {
                const basePrio = Number(parts[3]);
                localLanIpv4s.forEach((lanIp, idx) => {
                  const cloned = parts.slice();
                  cloned[0] = `${parts[0]}lan${idx}`;
                  if (Number.isFinite(basePrio) && basePrio > idx + 1) {
                    cloned[3] = String(basePrio - (idx + 1));
                  }
                  cloned[4] = lanIp;
                  emitLocalCandidate(cloned.join(" "), sdpMid, sdpMLineIndex);
                });
              }
            }
          }

          emitLocalCandidate(raw, sdpMid, sdpMLineIndex);
        }
      };

      const handleFatalFailure = () => {
        if (this.rtcPc !== pc) return;
        const wasConnected = this.p2pMediaReady;
        this.closeP2p();
        if (
          !this.manualDisconnect &&
          this.ws?.readyState === WebSocket.OPEN &&
          this.sessionId &&
          this.e2e
        ) {
          if (!wasConnected && this.p2pRetryCount < 3) {
            this.p2pRetryCount++;
            const viaTurn =
              hasTurn &&
              (Boolean(this.lastConnectParams?.forceTurnRelay) || this.p2pRetryCount >= 2);
            this.cb.onStatus(
              "connecting",
              viaTurn
                ? `Reintentando vía Relay TURN (${this.p2pRetryCount}/3)...`
                : `Reintentando túnel P2P directo (${this.p2pRetryCount}/3)...`
            );
            void this.startP2pNegotiation();
          } else if (!wasConnected) {
            this.cb.onStatus(
              "disconnected",
              hasTurn
                ? "No se pudo establecer la conexión (directa ni TURN). Revisa tu red o firewall."
                : "No se pudo establecer la conexión directa. Si usas VPN o una red restrictiva, intenta cambiar de red o desactivar la VPN."
            );
          }
        }
      };

      pc.onconnectionstatechange = () => {
        if (pc.connectionState === "failed" || pc.connectionState === "closed") {
          handleFatalFailure();
        }
      };

      pc.oniceconnectionstatechange = () => {
        if (pc.iceConnectionState === "failed") {
          handleFatalFailure();
        }
      };

      const controlDc = pc.createDataChannel("control", { ordered: true });
      this.rtcControlDc = controlDc;
      controlDc.onopen = () => {
        if (this.rtcControlDc !== controlDc) return;
        this.p2pControlReady = true;
        if (this.pendingStreamConfig) {
          try {
            controlDc.send(JSON.stringify(this.pendingStreamConfig));
          } catch {
            // ignore
          }
          this.pendingStreamConfig = null;
        }
        // Request an IDR keyframe as soon as control channel opens (prevents black screen!)
        this.requestKeyframe();
        // Immediate P2P RTT probe
        try {
          controlDc.send(JSON.stringify({ kind: "p2p_ping", timestamp: Date.now() }));
        } catch {
          // ignore
        }
      };
      controlDc.onclose = () => {
        if (this.rtcControlDc === controlDc) {
          this.p2pControlReady = false;
        }
      };
      controlDc.onmessage = (ev) => {
        if (typeof ev.data === "string") {
          try {
            const inner = JSON.parse(ev.data) as Record<string, unknown>;
            this.handleSessionMessage(inner);
          } catch {
            // ignore
          }
        }
      };

      const mediaDc = pc.createDataChannel("media", { ordered: true });
      mediaDc.binaryType = "arraybuffer";
      this.rtcMediaDc = mediaDc;
      mediaDc.onopen = () => {
        if (this.rtcMediaDc !== mediaDc) return;
        this.p2pMediaReady = true;
        this.p2pRetryCount = 0;
        if (this.p2pNegotiationTimer !== null) {
          window.clearTimeout(this.p2pNegotiationTimer);
          this.p2pNegotiationTimer = null;
        }
        if (this.p2pDiagTimer !== null) {
          window.clearInterval(this.p2pDiagTimer);
          this.p2pDiagTimer = null;
        }
        this.p2pMediaOpenMs = performance.now();
        this.cb.onStatus("connected", "Conexión establecida; comprobando ruta...");
        this.requestKeyframe();
        // Fast anti-black-screen watchdog: if 0 frames render within 700ms, re-request keyframe;
        // if still 0 frames by 1700ms (e.g. wedged GPU hardware decoder), auto-switch to software!
        if (this.firstFrameWatchdogTimer !== null) {
          window.clearInterval(this.firstFrameWatchdogTimer);
        }
        let ticks = 0;
        this.firstFrameWatchdogTimer = window.setInterval(() => {
          if (!this.p2pMediaReady || this.decodedFrameCount > 0) {
            if (this.firstFrameWatchdogTimer !== null) {
              window.clearInterval(this.firstFrameWatchdogTimer);
              this.firstFrameWatchdogTimer = null;
            }
            return;
          }
          ticks++;
          if (ticks === 1) {
            this.requestKeyframe();
          } else if (ticks === 2 && !this.forceSoftwareDecoder) {
            console.warn("No decoded frame within 1.4s on connect — switching to software VideoDecoder");
            this.forceSoftwareDecoder = true;
            this.awaitingKeyframe = true;
            void this.initVideoDecoder().then(() => this.requestKeyframe());
          } else {
            this.requestKeyframe();
            if (ticks >= 6 && this.firstFrameWatchdogTimer !== null) {
              window.clearInterval(this.firstFrameWatchdogTimer);
              this.firstFrameWatchdogTimer = null;
            }
          }
        }, 700);
        // Detect if the active WebRTC candidate pair is on the same LAN (private IP / mDNS host)
        void this.detectLanConnection(pc);
      };
      mediaDc.onclose = () => {
        if (this.rtcMediaDc === mediaDc) {
          this.p2pMediaReady = false;
          this.cb.onTransportChange?.("connecting");
        }
      };
      mediaDc.onmessage = (ev) => {
        if (ev.data instanceof ArrayBuffer) {
          this.handleP2pMediaChunk(ev.data);
        }
      };

      // Dedicated unordered/unreliable binary DataChannel for zero-friction mouse movement
      // (zero head-of-line blocking, 9-byte binary packet, backwards-compatible via 0x11 ack).
      const inputDc = pc.createDataChannel("input", {
        ordered: false,
        maxRetransmits: 0,
      });
      inputDc.binaryType = "arraybuffer";
      this.rtcInputDc = inputDc;
      inputDc.onopen = () => {
        if (this.rtcInputDc === inputDc) {
          this.p2pInputReady = true;
        }
      };
      inputDc.onclose = () => {
        if (this.rtcInputDc === inputDc) {
          this.p2pInputReady = false;
        }
      };
      inputDc.onmessage = (ev) => {
        if (this.rtcInputDc !== inputDc) return;
        if (ev.data instanceof ArrayBuffer && ev.data.byteLength >= 1) {
          const tag = new Uint8Array(ev.data)[0];
          if (tag === INPUT_PKT_READY_ACK) {
            this.p2pInputReady = true;
          }
        }
      };

      const offer = await pc.createOffer();
      await pc.setLocalDescription(offer);
      if (this.rtcPc !== pc) return;
      if (offer.sdp) {
        await this.sendEncryptedViaWs({ kind: "rtc_offer", sdp: offer.sdp });
      }
      offerQueued = true;
      for (const c of bufferedLocalIce.splice(0)) {
        if (this.rtcPc !== pc) break;
        void this.sendEncryptedViaWs({ kind: "rtc_ice_candidate", ...c });
      }
      // Guard against stalled ICE/DTLS handshake (12s window supports VPN RTT & TURN allocations)
      if (this.p2pNegotiationTimer !== null) {
        window.clearTimeout(this.p2pNegotiationTimer);
      }
      if (this.p2pDiagTimer !== null) {
        window.clearInterval(this.p2pDiagTimer);
      }
      this.p2pDiagTimer = window.setInterval(async () => {
        if (this.rtcPc !== pc || this.p2pMediaReady || this.manualDisconnect) {
          if (this.p2pDiagTimer !== null) {
            window.clearInterval(this.p2pDiagTimer);
            this.p2pDiagTimer = null;
          }
          return;
        }
        const ans = this.rtcRemoteDescSet ? "ok" : "wait";
        const lan = this.diagLanIps.length > 0 ? this.diagLanIps[0] : "none";
        let checks = "";
        try {
          const stats = await pc.getStats();
          let sent = 0, received = 0;
          stats.forEach((report) => {
            if (report.type === "candidate-pair") {
              sent += Number(report.requestsSent ?? 0);
              received += Number(report.responsesReceived ?? 0);
            }
          });
          checks = ` · checks:${sent}/${received}`;
        } catch { /* Statistics are optional on older WebViews. */ }
        if (this.rtcPc !== pc || this.p2pMediaReady || this.manualDisconnect) return;
        this.cb.onStatus(
          "connecting",
          `Estableciendo túnel P2P... [ice:${pc.iceConnectionState} · ans:${ans} · lan:${lan} · L:${this.diagLocalHost}h/${this.diagLocalSrflx}s/${this.diagLocalRelay}r · R:${this.diagRemoteHost}h/${this.diagRemoteSrflx}s/${this.diagRemoteRelay}r${checks} · local:${[...this.diagLocalHostAddrs].join(",") || "-"} · remoto:${[...this.diagRemoteHostAddrs].join(",") || "-"}]`
        );
      }, 2500);
      this.p2pNegotiationTimer = window.setTimeout(() => {
        this.p2pNegotiationTimer = null;
        if (
          this.rtcPc === pc &&
          !this.p2pMediaReady &&
          !this.manualDisconnect &&
          this.ws?.readyState === WebSocket.OPEN &&
          this.sessionId &&
          this.e2e
        ) {
          if (this.p2pRetryCount < 3) {
            this.p2pRetryCount++;
            const viaTurn =
              hasTurn &&
              (Boolean(this.lastConnectParams?.forceTurnRelay) || this.p2pRetryCount >= 2);
            this.cb.onStatus(
              "connecting",
              viaTurn
                ? `Reintentando vía Relay TURN (${this.p2pRetryCount}/3)...`
                : `Reintentando túnel P2P directo (${this.p2pRetryCount}/3)...`
            );
            void this.startP2pNegotiation();
          } else {
            this.closeP2p();
            this.cb.onStatus(
              "disconnected",
              hasTurn
                ? "Tiempo de espera agotado al establecer la conexión (directa y TURN). Intenta nuevamente."
                : "Tiempo de espera agotado al establecer la conexión. Si usas VPN o una red restrictiva, intenta nuevamente desde otra red."
            );
          }
        }
      }, 12000);
    } catch (err) {
      console.warn("WebRTC P2P negotiation failed:", err);
      this.closeP2p();
      this.cb.onStatus("disconnected", err instanceof Error ? err.message : "No se pudo iniciar la conexión P2P.");
    }
  }

  private async detectLanConnection(pc: RTCPeerConnection) {
    try {
      const stats = await pc.getStats();
      const candidates = new Map<string, { type?: string; ip?: string }>();
      let selectedPair: { localCandidateId?: string; remoteCandidateId?: string } | null = null;
      let selectedPairId: string | undefined;

      stats.forEach((report) => {
        if (report.type === "local-candidate" || report.type === "remote-candidate") {
          candidates.set(report.id, {
            type: report.candidateType as string | undefined,
            ip: (report.address || report.ip) as string | undefined,
          });
        } else if (report.type === "transport" && report.selectedCandidatePairId) {
          selectedPairId = report.selectedCandidatePairId as string;
        }
      });
      stats.forEach((report) => {
        if (report.type === "candidate-pair" &&
            (selectedPairId ? report.id === selectedPairId : report.nominated && report.state === "succeeded")) {
          selectedPair = {
            localCandidateId: report.localCandidateId as string | undefined,
            remoteCandidateId: report.remoteCandidateId as string | undefined,
          };
        }
      });

      if (!selectedPair) {
        if (this.rtcPc === pc && this.p2pMediaReady) this.cb.onTransportChange?.("unknown");
        return;
      }
      const pair = selectedPair as { localCandidateId?: string; remoteCandidateId?: string };
      const remote = pair.remoteCandidateId ? candidates.get(pair.remoteCandidateId) : undefined;
      const local = pair.localCandidateId ? candidates.get(pair.localCandidateId) : undefined;
      if (!local?.type || !remote?.type) {
        if (this.rtcPc === pc && this.p2pMediaReady) this.cb.onTransportChange?.("unknown");
        return;
      }
      const isRelay = remote?.type === "relay" || local?.type === "relay";
      const isPrivateIp = (ip?: string) => {
        if (!ip) return false;
        return (
          ip.endsWith(".local") ||
          ip.startsWith("192.168.") ||
          ip.startsWith("10.") ||
          ip.startsWith("100.") ||
          /^172\.(1[6-9]|2\d|3[0-1])\./.test(ip) ||
          ip.startsWith("fe80:") ||
          ip.startsWith("fd") ||
          ip === "127.0.0.1" ||
          ip === "::1"
        );
      };
      const isLan =
        !isRelay &&
        ((remote?.type === "host" && local?.type === "host") || isPrivateIp(remote?.ip));
      if (this.rtcPc === pc && this.p2pMediaReady) {
        if (isRelay) {
          this.cb.onTransportChange?.("relay", false);
          this.cb.onStatus("connected", "Conexión TURN Relay activa");
        } else if (isLan) {
          this.cb.onTransportChange?.("p2p", true);
          this.cb.onStatus("connected", "P2P Red Local (Ultra HD)");
        } else {
          this.cb.onTransportChange?.("p2p", false);
          this.cb.onStatus("connected", "P2P directo (DTLS/UDP) activo");
        }
      }
    } catch {
      if (this.rtcPc === pc && this.p2pMediaReady) this.cb.onTransportChange?.("unknown");
    }
  }

  private handleP2pMediaChunk(buffer: ArrayBuffer) {
    this.cb.onMetrics({ bytesReceived: buffer.byteLength });
    const bytes = new Uint8Array(buffer);
    if (bytes.length <= 6) return;

    const view = new DataView(bytes.buffer, bytes.byteOffset, 6);
    const msgId = view.getUint16(0, false);
    const chunkIdx = view.getUint16(2, false);
    const totalChunks = view.getUint16(4, false);
    const payload = bytes.subarray(6);

    if (totalChunks <= 1) {
      void this.handlePlainMediaPacket(payload);
      return;
    }

    if (chunkIdx >= totalChunks) return;

    let entry = this.p2pChunks.get(msgId);
    if (!entry) {
      if (this.p2pChunks.size > 32) {
        const oldestKey = this.p2pChunks.keys().next().value;
        if (oldestKey !== undefined) this.p2pChunks.delete(oldestKey);
      }
      entry = {
        total: totalChunks,
        received: 0,
        parts: new Array<Uint8Array | null>(totalChunks).fill(null),
      };
      this.p2pChunks.set(msgId, entry);
    }

    if (entry.parts[chunkIdx] === null) {
      // Copy chunk slice because underlying buffer may be reused
      entry.parts[chunkIdx] = new Uint8Array(payload);
      entry.received++;
    }

    if (entry.received === entry.total) {
      this.p2pChunks.delete(msgId);
      let totalLen = 0;
      for (const p of entry.parts) {
        if (p) totalLen += p.length;
      }
      const full = new Uint8Array(totalLen);
      let offset = 0;
      for (const p of entry.parts) {
        if (p) {
          full.set(p, offset);
          offset += p.length;
        }
      }
      void this.handlePlainMediaPacket(full);
    }
  }

  private async handlePlainMediaPacket(plain: Uint8Array) {
    if (plain.length < 2) return;

    const packetType = plain[0];

    if (packetType === PACKET_VIDEO_JPEG) {
      // Backward compatibility if the remote host is running an older JPEG build
      if (plain.length <= 9 || !this.cb.onBitmapFrame) return;
      try {
        const view = new DataView(plain.buffer, plain.byteOffset + 1, 8);
        const width = view.getUint32(0, false);
        const height = view.getUint32(4, false);
        const jpegBytes = plain.subarray(9);
        const blob = new Blob(
          [
            jpegBytes.buffer.slice(
              jpegBytes.byteOffset,
              jpegBytes.byteOffset + jpegBytes.byteLength
            ) as ArrayBuffer,
          ],
          { type: "image/jpeg" }
        );
        const bitmap = await createImageBitmap(blob);
        this.cb.onBitmapFrame(bitmap, width, height);
      } catch {
        // ignore
      }
      return;
    }

    if (packetType === PACKET_VIDEO_H264) {
      if (plain.length <= 14 || !this.videoDecoder || this.videoDecoder.state !== "configured") {
        return;
      }
      const isKeyframe = plain[1] === 1;
      const view = new DataView(plain.buffer, plain.byteOffset + 2, 12);
      const width = view.getUint32(0, false);
      const height = view.getUint32(4, false);
      const timestampMs = view.getUint32(8, false);
      const h264Data = plain.subarray(14);

      if (width !== this.lastVideoW || height !== this.lastVideoH) {
        this.lastVideoW = width;
        this.lastVideoH = height;
        if (!isKeyframe) {
          this.awaitingKeyframe = true;
          this.requestKeyframe();
          return;
        }
      }

      if (this.awaitingKeyframe) {
        if (!isKeyframe) return;
        this.awaitingKeyframe = false;
      }

      // Prevent decoder queue buildup for ultra-low latency
      if (this.videoDecoder.decodeQueueSize > 3 && !isKeyframe) {
        this.awaitingKeyframe = true;
        this.requestKeyframe();
        return;
      }

      try {
        const chunk = new EncodedVideoChunk({
          type: isKeyframe ? "key" : "delta",
          timestamp: timestampMs * 1000, // microseconds
          data: h264Data,
        });
        this.lastH264InputMs = performance.now();
        this.videoDecoder.decode(chunk);
      } catch {
        this.awaitingKeyframe = true;
        this.requestKeyframe();
      }
    } else if (packetType === PACKET_AUDIO_OPUS) {
      if (this.audioMuted || this.voiceActive || plain.length <= 7) return;
      this.decodeSystemOpus(plain.subarray(1));
    } else if (packetType === PACKET_AUDIO_PCM16) {
      if (this.audioMuted || this.voiceActive || plain.length <= 7) return;
      this.playAudioPacket(plain.subarray(1));
    } else if (packetType === PACKET_VOICE_OPUS) {
      if (plain.length <= 6) return;
      this.decodeVoiceOpus(plain.subarray(1));
    } else if (packetType === PACKET_VOICE_PCM) {
      if (!this.voiceActive || plain.length <= 6) return;
      this.playVoicePacket(plain.subarray(1));
    }
  }

  private closeOpusCodecs() {
    for (const dec of [this.sysOpusDecoder, this.voiceOpusDecoder]) {
      if (dec) {
        try {
          if (dec.state !== "closed") dec.close();
        } catch {
          // ignore
        }
      }
    }
    this.sysOpusDecoder = null;
    this.sysOpusCfg = "";
    this.voiceOpusDecoder = null;
    this.voiceOpusCfg = "";
  }

  private decodeSystemOpus(payload: Uint8Array) {
    if (typeof AudioDecoder === "undefined") return;
    const view = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
    const channels = Math.max(1, Math.min(2, view.getUint16(4, false)));
    const opusBytes = payload.subarray(6);
    // RFC 6716 Opus decodes cleanly at 48 kHz regardless of encoder rate (16/24/48 kHz)
    const decodeRate = 48000;
    const cfgKey = `${decodeRate}:${channels}`;

    if (!this.sysOpusDecoder || this.sysOpusDecoder.state === "closed" || this.sysOpusCfg !== cfgKey) {
      try {
        if (this.sysOpusDecoder && this.sysOpusDecoder.state !== "closed") {
          this.sysOpusDecoder.close();
        }
      } catch {
        // ignore
      }
      this.sysOpusCfg = cfgKey;
      try {
        this.sysOpusDecoder = new AudioDecoder({
          output: (audioData) => {
            this.playDecodedAudioData(audioData, false);
          },
          error: () => {
            this.sysOpusDecoder = null;
          },
        });
        this.sysOpusDecoder.configure({
          codec: "opus",
          sampleRate: decodeRate,
          numberOfChannels: channels,
        });
      } catch {
        this.sysOpusDecoder = null;
        return;
      }
    }

    if (this.sysOpusDecoder && this.sysOpusDecoder.state === "configured") {
      try {
        const chunk = new EncodedAudioChunk({
          type: "key",
          timestamp: this.sysOpusTsUs,
          data: opusBytes,
        });
        this.sysOpusTsUs += 20_000;
        this.sysOpusDecoder.decode(chunk);
      } catch {
        // ignore transient corrupt packet
      }
    }
  }

  private decodeVoiceOpus(payload: Uint8Array) {
    if (typeof AudioDecoder === "undefined" || !this.voiceActive) return;
    const view = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
    const channels = Math.max(1, Math.min(2, view.getUint8(4)));
    const opusBytes = payload.subarray(5);
    // RFC 6716 Opus decodes cleanly at 48 kHz regardless of encoder rate
    const decodeRate = 48000;
    const cfgKey = `${decodeRate}:${channels}`;

    if (!this.voiceOpusDecoder || this.voiceOpusDecoder.state === "closed" || this.voiceOpusCfg !== cfgKey) {
      try {
        if (this.voiceOpusDecoder && this.voiceOpusDecoder.state !== "closed") {
          this.voiceOpusDecoder.close();
        }
      } catch {
        // ignore
      }
      this.voiceOpusCfg = cfgKey;
      try {
        this.voiceOpusDecoder = new AudioDecoder({
          output: (audioData) => {
            this.playDecodedAudioData(audioData, true);
          },
          error: () => {
            this.voiceOpusDecoder = null;
          },
        });
        this.voiceOpusDecoder.configure({
          codec: "opus",
          sampleRate: decodeRate,
          numberOfChannels: channels,
        });
      } catch {
        this.voiceOpusDecoder = null;
        return;
      }
    }

    if (this.voiceOpusDecoder && this.voiceOpusDecoder.state === "configured") {
      try {
        const chunk = new EncodedAudioChunk({
          type: "key",
          timestamp: this.voiceOpusTsUs,
          data: opusBytes,
        });
        this.voiceOpusTsUs += 40_000;
        this.voiceOpusDecoder.decode(chunk);
      } catch {
        // ignore
      }
    }
  }

  private playDecodedAudioData(audioData: AudioData, isVoice: boolean) {
    try {
      const sampleRate = audioData.sampleRate;
      const channels = Math.max(1, Math.min(2, audioData.numberOfChannels));
      const frames = audioData.numberOfFrames;
      if (frames <= 0) return;

      if (isVoice) {
        if (!this.voiceAudioCtx) {
          this.voiceAudioCtx = new AudioContext({ sampleRate });
          this.nextVoiceTime = this.voiceAudioCtx.currentTime + 0.04;
        }
        if (this.voiceAudioCtx.state === "suspended") {
          this.voiceAudioCtx.resume().catch(() => {});
        }
        const buf = this.voiceAudioCtx.createBuffer(channels, frames, sampleRate);
        let peak = 0;
        const isPlanar = audioData.format?.endsWith("-planar");
        if (isPlanar) {
          for (let ch = 0; ch < channels; ch++) {
            const dst = buf.getChannelData(ch);
            audioData.copyTo(dst, { planeIndex: ch, format: "f32-planar" });
            for (let i = 0; i < dst.length; i++) {
              const a = Math.abs(dst[i]);
              if (a > peak) peak = a;
            }
          }
        } else {
          const interleaved = new Float32Array(frames * channels);
          audioData.copyTo(interleaved, { planeIndex: 0, format: "f32" });
          for (let ch = 0; ch < channels; ch++) {
            const dst = buf.getChannelData(ch);
            for (let i = 0; i < frames; i++) {
              const v = interleaved[i * channels + ch];
              if (Math.abs(v) > peak) peak = Math.abs(v);
              dst[i] = v;
            }
          }
        }
        if (peak > 0.045) {
          this.lastVoicePlaybackMs = performance.now();
        }
        const src = this.voiceAudioCtx.createBufferSource();
        src.buffer = buf;
        src.connect(this.voiceAudioCtx.destination);
        const now = this.voiceAudioCtx.currentTime;
        if (this.nextVoiceTime < now || this.nextVoiceTime > now + 0.25) {
          this.nextVoiceTime = now + 0.03;
        }
        src.start(this.nextVoiceTime);
        this.nextVoiceTime += buf.duration;
      } else {
        if (this.audioMuted || this.voiceActive) return;
        if (!this.audioCtx) {
          this.audioCtx = new AudioContext({ sampleRate });
          this.audioRecordDest = this.audioCtx.createMediaStreamDestination();
          this.nextAudioTime = this.audioCtx.currentTime + 0.05;
        }
        if (this.audioCtx.state === "suspended") {
          this.audioCtx.resume().catch(() => {});
        }
        const buf = this.audioCtx.createBuffer(channels, frames, sampleRate);
        const isPlanar = audioData.format?.endsWith("-planar");
        if (isPlanar) {
          for (let ch = 0; ch < channels; ch++) {
            audioData.copyTo(buf.getChannelData(ch), { planeIndex: ch, format: "f32-planar" });
          }
        } else {
          const interleaved = new Float32Array(frames * channels);
          audioData.copyTo(interleaved, { planeIndex: 0, format: "f32" });
          for (let ch = 0; ch < channels; ch++) {
            const dst = buf.getChannelData(ch);
            for (let i = 0; i < frames; i++) {
              dst[i] = interleaved[i * channels + ch];
            }
          }
        }
        const src = this.audioCtx.createBufferSource();
        src.buffer = buf;
        src.connect(this.audioCtx.destination);
        if (this.audioRecordDest) {
          src.connect(this.audioRecordDest);
        }
        const now = this.audioCtx.currentTime;
        if (this.nextAudioTime < now || this.nextAudioTime > now + 0.3) {
          this.nextAudioTime = now + 0.04;
        }
        src.start(this.nextAudioTime);
        this.nextAudioTime += buf.duration;
      }
    } catch {
      // ignore audio decode playback error
    } finally {
      audioData.close();
    }
  }

  private playVoicePacket(payload: Uint8Array) {
    const view = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
    const sampleRate = view.getUint32(0, false);
    const channels = Math.max(1, Math.min(2, view.getUint8(4)));
    const pcmBytes = payload.subarray(5);
    const totalSamples = Math.floor(pcmBytes.byteLength / 2);
    const frameCount = Math.floor(totalSamples / channels);
    if (frameCount <= 0 || sampleRate < 8000 || sampleRate > 96000) return;

    if (!this.voiceAudioCtx) {
      this.voiceAudioCtx = new AudioContext({ sampleRate });
      this.nextVoiceTime = this.voiceAudioCtx.currentTime + 0.04;
    }
    if (this.voiceAudioCtx.state === "suspended") {
      this.voiceAudioCtx.resume().catch(() => {});
    }

    const audioBuffer = this.voiceAudioCtx.createBuffer(channels, frameCount, sampleRate);
    const pcmView = new DataView(pcmBytes.buffer, pcmBytes.byteOffset, pcmBytes.byteLength);
    let peak = 0;
    for (let ch = 0; ch < channels; ch++) {
      const channelData = audioBuffer.getChannelData(ch);
      for (let i = 0; i < frameCount; i++) {
        const sampleIdx = (i * channels + ch) * 2;
        const raw = pcmView.getInt16(sampleIdx, true);
        const abs = raw < 0 ? -raw : raw;
        if (abs > peak) peak = abs;
        channelData[i] = raw / 32768;
      }
    }
    if (peak > 140) {
      this.lastVoicePlaybackMs = performance.now();
    }

    const src = this.voiceAudioCtx.createBufferSource();
    src.buffer = audioBuffer;
    src.connect(this.voiceAudioCtx.destination);
    const now = this.voiceAudioCtx.currentTime;
    if (this.nextVoiceTime < now || this.nextVoiceTime > now + 0.25) {
      this.nextVoiceTime = now + 0.03;
    }
    src.start(this.nextVoiceTime);
    this.nextVoiceTime += audioBuffer.duration;
  }

  private playAudioPacket(payload: Uint8Array) {
    const view = new DataView(payload.buffer, payload.byteOffset, payload.byteLength);
    const sampleRate = view.getUint32(0, false);
    const channels = Math.max(1, Math.min(2, view.getUint16(4, false)));
    const pcmBytes = payload.subarray(6);
    const totalSamples = Math.floor(pcmBytes.byteLength / 2);
    const frameCount = Math.floor(totalSamples / channels);
    if (frameCount <= 0 || sampleRate < 8000 || sampleRate > 192000) return;

    if (!this.audioCtx) {
      this.audioCtx = new AudioContext({ sampleRate });
      this.audioRecordDest = this.audioCtx.createMediaStreamDestination();
      this.nextAudioTime = this.audioCtx.currentTime + 0.05;
    }
    if (this.audioCtx.state === "suspended") {
      this.audioCtx.resume().catch(() => {});
    }

    const audioBuffer = this.audioCtx.createBuffer(channels, frameCount, sampleRate);
    const pcmView = new DataView(pcmBytes.buffer, pcmBytes.byteOffset, pcmBytes.byteLength);

    for (let ch = 0; ch < channels; ch++) {
      const channelData = audioBuffer.getChannelData(ch);
      for (let i = 0; i < frameCount; i++) {
        const sampleIdx = (i * channels + ch) * 2;
        const sample = pcmView.getInt16(sampleIdx, true);
        channelData[i] = sample / 32768.0;
      }
    }

    const source = this.audioCtx.createBufferSource();
    source.buffer = audioBuffer;
    source.connect(this.audioCtx.destination);
    if (this.audioRecordDest) {
      source.connect(this.audioRecordDest);
    }

    const now = this.audioCtx.currentTime;
    if (this.nextAudioTime < now || this.nextAudioTime > now + 0.35) {
      this.nextAudioTime = now + 0.04;
    }
    source.start(this.nextAudioTime);
    this.nextAudioTime += audioBuffer.duration;
  }

  private handleSessionMessage(msg: Record<string, unknown>) {
    switch (msg.kind) {
      case "clipboard_sync": {
        if (typeof msg.text === "string") {
          this.cb.onClipboard(msg.text);
        }
        break;
      }

      case "clipboard_files_available": {
        const files = (msg.files as ClipboardFileInfo[]) || [];
        if (files.length > 0) {
          this.cb.onClipboardFiles(files);
        }
        break;
      }

      case "file_list_response": {
        this.cb.onFileList({
          currentPath: (msg.current_path as string) || "",
          parentPath: (msg.parent_path as string | null) ?? null,
          entries: (msg.entries as FileEntry[]) || [],
          error: (msg.error as string | null) ?? null,
        });
        break;
      }

      case "file_chunk": {
        const tid = msg.transfer_id as string;
        const fileName = String(msg.file_name || "remote-file");
        const offset = Number(msg.offset || 0);
        const totalSize = Number(msg.total_size || 0);
        const isLast = Boolean(msg.is_last);
        const isDir = Boolean(msg.is_dir);
        const batchId = (msg.batch_id as string | null) ?? null;
        const batchRoot = (msg.batch_root as string | null) ?? null;
        const batchTotalFiles = Number(msg.batch_total_files || 1);
        const batchFileIndex = Number(msg.batch_file_index || 0);
        const batchTotalBytes = Number(msg.batch_total_bytes ?? totalSize);
        const batchIsLast = batchId ? Boolean(msg.batch_is_last) : isLast;
        const dataB64 = (msg.data as string) || "";
        const estBytes = dataB64
          ? Math.floor((dataB64.length * 3) / 4) -
            (dataB64.endsWith("==") ? 2 : dataB64.endsWith("=") ? 1 : 0)
          : 0;

        const progressKey = batchId || tid;
        let prog = this.downloadProgress.get(progressKey);
        if (!prog) {
          prog = {
            label: batchRoot || fileName,
            startedAt: performance.now(),
            transferredBytes: 0,
            totalBytes: Math.max(batchTotalBytes, totalSize),
            totalFiles: Math.max(1, batchTotalFiles),
            fileIndex: batchFileIndex,
            lastReportMs: 0,
          };
          this.downloadProgress.set(progressKey, prog);
        }
        prog.transferredBytes += Math.max(0, estBytes);
        prog.fileIndex = batchFileIndex;
        const now = performance.now();
        if (now - prog.lastReportMs >= 150 || batchIsLast) {
          prog.lastReportMs = now;
          const elapsedSec = Math.max(0.05, (now - prog.startedAt) / 1000);
          this.cb.onTransferProgress?.({
            direction: "download",
            label: prog.label,
            currentFile: fileName,
            fileIndex: prog.fileIndex + 1,
            totalFiles: prog.totalFiles,
            transferredBytes: prog.transferredBytes,
            totalBytes: Math.max(prog.totalBytes, prog.transferredBytes),
            speedBps: prog.transferredBytes / elapsedSec,
          });
        }

        if (isTauriEnv()) {
          const label = prog.label;
          const copyOnFinish = batchIsLast && (this.cb.shouldCopyDownloadToClipboard?.(label) ?? true);
          this.downloadWriteQueue = this.downloadWriteQueue
            .then(async () => {
              const savedPath = await writeDownloadChunk({
                transferId: tid,
                relPath: fileName,
                offset,
                dataB64,
                isLast,
                isDir,
                copyToClipboard: copyOnFinish,
                clipboardRoot: batchRoot,
              });
              if (batchIsLast) {
                this.downloadProgress.delete(progressKey);
                this.cb.onTransferProgress?.(null);
                if (savedPath) {
                  this.cb.onFileSavedToLocal?.(savedPath, label);
                }
                this.cb.onFileStatus(true, `Descargado: ${label}`);
              }
            })
            .catch((err) => {
              this.downloadProgress.delete(progressKey);
              this.cb.onTransferProgress?.(null);
              this.cb.onFileStatus(false, `Error guardando ${label}: ${String(err)}`);
            });
          break;
        }

        // Non-Tauri web browser fallback (in-memory Blob)
        if (isDir) {
          if (batchIsLast) {
            this.downloadProgress.delete(progressKey);
            this.cb.onTransferProgress?.(null);
          }
          break;
        }
        const chunkBytes = dataB64 ? base64ToBytes(dataB64) : new Uint8Array(0);
        let dl = this.downloads.get(tid);
        if (!dl) {
          dl = { fileName, totalSize, chunks: [], received: 0 };
          this.downloads.set(tid, dl);
        }
        dl.chunks.push(chunkBytes);
        dl.received += chunkBytes.length;

        if (isLast) {
          this.downloads.delete(tid);
          const blob = new Blob(dl.chunks as BlobPart[]);
          this.cb.onFileDownloadComplete(dl.fileName, blob);
          if (batchIsLast) {
            this.downloadProgress.delete(progressKey);
            this.cb.onTransferProgress?.(null);
            this.cb.onFileStatus(true, `Descargado: ${batchRoot || dl.fileName}`);
          }
        }
        break;
      }

      case "file_transfer_status": {
        this.cb.onFileStatus(Boolean(msg.ok), String(msg.message || ""));
        break;
      }

      case "rtc_answer": {
        const sdp = msg.sdp as string | undefined;
        if (sdp && this.rtcPc) {
          void this.rtcPc
            .setRemoteDescription({ type: "answer", sdp })
            .then(async () => {
              this.rtcRemoteDescSet = true;
              const queued = this.pendingRemoteIce.splice(0);
              for (const cand of queued) {
                await this.rtcPc?.addIceCandidate(cand).catch(() => {});
              }
            })
            .catch(() => {
              this.closeP2p();
            });
        }
        break;
      }

      case "rtc_ice_candidate": {
        const candidate = msg.candidate as string | undefined;
        if (candidate && this.rtcPc) {
          if (candidate.includes(" typ host")) {
            this.diagRemoteHost++;
            const fields = candidate.split(/\s+/);
            if (fields.length >= 6) this.diagRemoteHostAddrs.add(`${fields[4]}:${fields[5]}`);
          }
          else if (candidate.includes(" typ srflx")) this.diagRemoteSrflx++;
          else if (candidate.includes(" typ relay")) this.diagRemoteRelay++;
          const init: RTCIceCandidateInit = {
            candidate,
            // Older Rust hosts send an empty MID with a valid m-line index.
            // Omit the unknown MID and use the m-line index instead.
            sdpMid: typeof msg.sdp_mid === "string" && msg.sdp_mid.length > 0
              ? msg.sdp_mid : undefined,
            sdpMLineIndex: (msg.sdp_mline_index as number | null) ?? undefined,
          };
          if (!this.rtcRemoteDescSet) {
            this.pendingRemoteIce.push(init);
          } else {
            void this.rtcPc.addIceCandidate(init).catch((err) => {
              console.warn("No se pudo agregar un candidato ICE remoto:", err);
            });
          }
        }
        break;
      }

      case "p2p_pong": {
        const sentTs = Number(msg.timestamp || 0);
        if (sentTs > 0) {
          this.cb.onMetrics({ rttMs: Math.max(1, Date.now() - sentTs) });
        }
        break;
      }

      case "voice_call_control": {
        const action = String(msg.action || "");
        if (action === "start" || action === "accept") {
          this.voiceActive = true;
          if (this.audioCtx && this.audioCtx.state === "running") {
            this.audioCtx.suspend().catch(() => {});
          }
        } else if (action === "end") {
          this.voiceActive = false;
          if (this.audioCtx && this.audioCtx.state === "suspended" && !this.audioMuted) {
            this.audioCtx.resume().catch(() => {});
          }
        }
        if (action) {
          this.cb.onVoiceCallControl?.(action);
        }
        break;
      }

      case "chat_message": {
        this.cb.onChatMessage?.({
          sender: String(msg.sender || "Remoto"),
          text: String(msg.text || ""),
          timestamp: Number(msg.timestamp || Date.now()),
        });
        break;
      }

      case "privacy_screen_state": {
        this.cb.onPrivacyScreenState?.(Boolean(msg.enabled));
        break;
      }

      case "cursor_shape": {
        const raw = typeof msg.shape === "string" ? msg.shape : "default";
        this.cb.onCursorShape?.(raw as CursorShape);
        break;
      }

      case "backstage_exec_result": {
        this.cb.onBackstageExecResult?.({
          request_id: String(msg.request_id || ""),
          stdout: String(msg.stdout || ""),
          stderr: String(msg.stderr || ""),
          exit_code: Number(msg.exit_code ?? 0),
        });
        break;
      }

      case "backstage_sys_info": {
        this.cb.onBackstageSysInfo?.({
          cpu_percent: Number(msg.cpu_percent ?? 0),
          ram_used_mb: Number(msg.ram_used_mb ?? 0),
          ram_total_mb: Number(msg.ram_total_mb ?? 0),
          temp_c: msg.temp_c === null || msg.temp_c === undefined ? null : Number(msg.temp_c),
          uptime_secs: Number(msg.uptime_secs ?? 0),
          mac_addresses: Array.isArray(msg.mac_addresses) ? (msg.mac_addresses as string[]) : [],
          disks: Array.isArray(msg.disks) ? (msg.disks as BackstageSysInfo["disks"]) : [],
          processes: Array.isArray(msg.processes) ? (msg.processes as BackstageSysInfo["processes"]) : [],
          services: Array.isArray(msg.services) ? (msg.services as BackstageSysInfo["services"]) : [],
        });
        break;
      }

      case "backstage_action_result": {
        this.cb.onBackstageActionResult?.(Boolean(msg.ok), String(msg.message || ""));
        break;
      }
    }
  }

  private sendEncryptedViaWs(inner: Record<string, unknown>): Promise<void> {
    const task = this.sendQueue.then(async () => {
      if (!this.ws || this.ws.readyState !== WebSocket.OPEN || !this.e2e || !this.sessionId) {
        return;
      }
      const payload = await this.e2e.encryptJson(inner);
      if (this.ws && this.ws.readyState === WebSocket.OPEN && this.sessionId) {
        this.ws.send(
          JSON.stringify({
            type: "encrypted_relay",
            session_id: this.sessionId,
            payload,
          })
        );
      }
    });
    this.sendQueue = task.catch(() => {});
    return task;
  }

  private sendEncrypted(inner: Record<string, unknown>): Promise<void> {
    if (this.rtcControlDc && this.rtcControlDc.readyState === "open") {
      try {
        this.p2pControlReady = true;
        this.rtcControlDc.send(JSON.stringify(inner));
        return Promise.resolve();
      } catch (err) {
        this.p2pControlReady = false;
        if (inner.kind === "file_chunk" || inner.kind === "clipboard_file_paste") {
          return Promise.reject(err);
        }
      }
    }
    if (inner.kind === "stream_config") {
      this.pendingStreamConfig = inner;
    }
    if (inner.kind === "file_chunk" || inner.kind === "clipboard_file_paste") {
      return Promise.reject(new Error("El canal de transferencia está desconectado"));
    }
    // Strictly P2P-only: never relay control/input/files through the signaling server.
    return Promise.resolve();
  }

  requestKeyframe() {
    void this.sendEncrypted({ kind: "request_keyframe" });
  }

  sendVoiceControl(action: "start" | "accept" | "end" | "mute" | "unmute") {
    if (action === "start" || action === "accept") {
      this.voiceActive = true;
      if (this.audioCtx && this.audioCtx.state === "running") {
        this.audioCtx.suspend().catch(() => {});
      }
    } else if (action === "end") {
      this.voiceActive = false;
      if (this.audioCtx && this.audioCtx.state === "suspended" && !this.audioMuted) {
        this.audioCtx.resume().catch(() => {});
      }
    }
    this.sendAdminCommand({ kind: "voice_call_control", action });
  }

  sendChatMessage(sender: string, text: string) {
    const clean = text.trim();
    if (!clean) return;
    void this.sendEncrypted({
      kind: "chat_message",
      sender,
      text: clean,
      timestamp: Date.now(),
    });
  }

  sendVoicePcm(sampleRate: number, channels: number, pcmBytes: Uint8Array) {
    if (!this.rtcMediaDc || this.rtcMediaDc.readyState !== "open") return;
    if (this.rtcMediaDc.bufferedAmount > 64 * 1024) return;

    const ch = Math.max(1, Math.min(2, channels));
    // Send direct 16 kHz mono PCM16 (only ~32 KB/s when speaking, 0 KB/s when silent)
    // so viewer voice ALWAYS plays reliably on the remote host's speakers/headphones
    // without WebCodecs AudioEncoder quirks or viewer-side ducking drops.
    const pkt = new Uint8Array(6 + pcmBytes.byteLength);
    pkt[0] = PACKET_VOICE_PCM;
    const view = new DataView(pkt.buffer);
    view.setUint32(1, sampleRate, false);
    pkt[5] = ch;
    pkt.set(pcmBytes, 6);
    try {
      this.rtcMediaDc.send(pkt.buffer);
    } catch {
      // ignore transient channel error
    }
  }

  private sendAdminCommand(inner: Record<string, unknown>) {
    if (this.rtcControlDc && this.rtcControlDc.readyState === "open") {
      try {
        this.rtcControlDc.send(JSON.stringify(inner));
        return;
      } catch {
        // fall back to encrypted WebSocket relay
      }
    }
    void this.sendEncryptedViaWs(inner);
  }

  sendSas() {
    this.sendAdminCommand({ kind: "send_sas" });
  }

  sendRemoteReboot(safeMode: boolean) {
    this.sendAdminCommand({ kind: "remote_reboot", safe_mode: safeMode });
  }

  setPrivacyScreen(enabled: boolean) {
    this.sendAdminCommand({ kind: "set_privacy_screen", enabled });
  }

  backstageExec(requestId: string, shell: "powershell" | "cmd", command: string) {
    this.sendAdminCommand({
      kind: "backstage_exec",
      request_id: requestId,
      shell,
      command,
    });
  }

  requestBackstageSysInfo() {
    this.sendAdminCommand({ kind: "backstage_sys_info_request" });
  }

  backstageKillProcess(pid: number) {
    this.sendAdminCommand({ kind: "backstage_kill_process", pid });
  }

  backstageServiceAction(name: string, action: "start" | "stop" | "restart") {
    this.sendAdminCommand({ kind: "backstage_service_action", name, action });
  }

  isFastInputReady(): boolean {
    return (
      this.p2pInputReady &&
      this.rtcInputDc !== null &&
      this.rtcInputDc.readyState === "open"
    );
  }

  sendMouseMove(x: number, y: number) {
    if (
      this.p2pInputReady &&
      this.rtcInputDc &&
      this.rtcInputDc.readyState === "open"
    ) {
      // Drop transient mouse move if unreliable channel already has buffered data (never queue lag!)
      if (this.rtcInputDc.bufferedAmount > 2048) return;
      try {
        this.mouseMoveView.setUint8(0, INPUT_PKT_MOUSE_MOVE);
        this.mouseMoveView.setFloat32(1, x, false);
        this.mouseMoveView.setFloat32(5, y, false);
        this.rtcInputDc.send(this.mouseMoveBuf);
        return;
      } catch {
        this.p2pInputReady = false;
      }
    }
    void this.sendEncrypted({ kind: "mouse_move", x, y });
  }

  sendMouseButton(
    button: "left" | "right" | "middle",
    pressed: boolean,
    x: number,
    y: number
  ) {
    void this.sendEncrypted({ kind: "mouse_button", button, pressed, x, y });
  }

  sendMouseScroll(deltaX: number, deltaY: number) {
    void this.sendEncrypted({ kind: "mouse_scroll", delta_x: deltaX, delta_y: deltaY });
  }

  sendKeyEvent(code: string, key: string, pressed: boolean) {
    void this.sendEncrypted({ kind: "key_event", code, key, pressed });
  }

  sendStreamConfig(
    fps: number,
    bitrateKbps: number,
    displayIndex: number,
    scale: number,
    showCursor = false
  ) {
    void this.sendEncrypted({
      kind: "stream_config",
      fps,
      quality: 75,
      bitrate_kbps: bitrateKbps,
      display_index: displayIndex,
      scale,
      show_cursor: showCursor,
    });
  }

  sendClipboard(text: string) {
    void this.sendEncrypted({ kind: "clipboard_sync", text });
  }

  requestFileList(path?: string) {
    void this.sendEncrypted({ kind: "file_list_request", path: path ?? null });
  }

  requestFileDownload(path: string) {
    void this.sendEncrypted({ kind: "file_download_request", path });
  }

  cancelActiveTransfer() {
    this.transferCancelled = true;
    this.cb.onTransferProgress?.(null);
  }

  private async waitForControlBuffer(): Promise<void> {
    const HIGH_WATER = 768 * 1024;
    const LOW_WATER = 256 * 1024;
    while (
      !this.transferCancelled &&
      this.rtcControlDc &&
      this.rtcControlDc.readyState === "open" &&
      this.rtcControlDc.bufferedAmount > HIGH_WATER
    ) {
      const dc = this.rtcControlDc;
      try {
        dc.bufferedAmountLowThreshold = LOW_WATER;
      } catch {
        // ignore
      }
      await new Promise<void>((resolve) => {
        let done = false;
        const finish = () => {
          if (done) return;
          done = true;
          dc.removeEventListener("bufferedamountlow", finish);
          window.clearTimeout(timer);
          resolve();
        };
        dc.addEventListener("bufferedamountlow", finish, { once: true });
        const timer = window.setTimeout(finish, 40);
      });
    }
  }

  async uploadFile(file: File, targetDir?: string) {
    await this.uploadBrowserFiles(
      [{ file, relPath: file.name }],
      targetDir,
      file.name
    );
  }

  async uploadBrowserFiles(
    items: { file: File; relPath: string }[],
    targetDir?: string,
    label?: string
  ) {
    if (items.length === 0) return;
    this.transferCancelled = false;
    const chunkSize = 32 * 1024;
    const totalBytes = items.reduce((acc, it) => acc + it.file.size, 0);
    const startedAt = performance.now();
    let transferredBytes = 0;
    let lastReportMs = 0;
    const batchLabel = label || (items.length === 1 ? items[0].relPath : `${items.length} archivos`);

    try {
      for (let idx = 0; idx < items.length; idx++) {
        if (this.transferCancelled) break;
        const { file, relPath } = items[idx];
        const transferId = crypto.randomUUID();
        const totalSize = file.size;

        if (totalSize === 0) {
          await this.waitForControlBuffer();
          await this.sendEncrypted({
            kind: "file_chunk",
            transfer_id: transferId,
            file_name: relPath,
            target_dir: targetDir ?? null,
            offset: 0,
            total_size: 0,
            data: "",
            is_last: true,
            is_dir: false,
          });
          continue;
        }

        let offset = 0;
        while (offset < totalSize && !this.transferCancelled) {
          await this.waitForControlBuffer();
          if (this.transferCancelled) break;
          const slice = file.slice(offset, offset + chunkSize);
          const buf = new Uint8Array(await slice.arrayBuffer());
          const isLast = offset + buf.length >= totalSize;
          await this.sendEncrypted({
            kind: "file_chunk",
            transfer_id: transferId,
            file_name: relPath,
            target_dir: targetDir ?? null,
            offset,
            total_size: totalSize,
            data: bytesToBase64(buf),
            is_last: isLast,
            is_dir: false,
          });
          offset += buf.length;
          transferredBytes += buf.length;

          const now = performance.now();
          if (now - lastReportMs >= 120 || isLast) {
            lastReportMs = now;
            const elapsedSec = Math.max(0.05, (now - startedAt) / 1000);
            this.cb.onTransferProgress?.({
              direction: "upload",
              label: batchLabel,
              currentFile: relPath,
              fileIndex: idx + 1,
              totalFiles: items.length,
              transferredBytes,
              totalBytes: Math.max(totalBytes, transferredBytes),
              speedBps: transferredBytes / elapsedSec,
            });
          }
        }
      }
    } finally {
      this.cb.onTransferProgress?.(null);
    }
  }

  async pasteFileToHost(file: File, pasteAfterReceive: boolean) {
    await this.pasteBrowserFilesToHost(
      [{ file, relPath: file.name }],
      null,
      pasteAfterReceive,
      file.name
    );
  }

  async pasteBrowserFilesToHost(
    items: { file: File; relPath: string }[],
    clipboardRoot: string | null,
    pasteAfterReceive: boolean,
    label?: string
  ) {
    if (items.length === 0) return;
    this.transferCancelled = false;
    const chunkSize = 32 * 1024;
    const totalBytes = items.reduce((acc, it) => acc + it.file.size, 0);
    const startedAt = performance.now();
    let transferredBytes = 0;
    let lastReportMs = 0;
    const batchLabel = label || clipboardRoot || items[0].relPath;

    try {
      for (let idx = 0; idx < items.length; idx++) {
        if (this.transferCancelled) break;
        const { file, relPath } = items[idx];
        const isLastItem = idx + 1 === items.length;
        const transferId = crypto.randomUUID();
        const totalSize = file.size;

        if (totalSize === 0) {
          await this.waitForControlBuffer();
          await this.sendEncrypted({
            kind: "clipboard_file_paste",
            transfer_id: transferId,
            file_name: relPath,
            offset: 0,
            total_size: 0,
            data: "",
            is_last: true,
            paste_after_receive: pasteAfterReceive && isLastItem,
            is_dir: false,
            clipboard_root: clipboardRoot,
          });
          continue;
        }

        let offset = 0;
        while (offset < totalSize && !this.transferCancelled) {
          await this.waitForControlBuffer();
          if (this.transferCancelled) break;
          const slice = file.slice(offset, offset + chunkSize);
          const buf = new Uint8Array(await slice.arrayBuffer());
          const isLast = offset + buf.length >= totalSize;
          await this.sendEncrypted({
            kind: "clipboard_file_paste",
            transfer_id: transferId,
            file_name: relPath,
            offset,
            total_size: totalSize,
            data: bytesToBase64(buf),
            is_last: isLast,
            paste_after_receive: pasteAfterReceive && isLastItem,
            is_dir: false,
            clipboard_root: clipboardRoot,
          });
          offset += buf.length;
          transferredBytes += buf.length;

          const now = performance.now();
          if (now - lastReportMs >= 120 || isLast) {
            lastReportMs = now;
            const elapsedSec = Math.max(0.05, (now - startedAt) / 1000);
            this.cb.onTransferProgress?.({
              direction: "upload",
              label: batchLabel,
              currentFile: relPath,
              fileIndex: idx + 1,
              totalFiles: items.length,
              transferredBytes,
              totalBytes: Math.max(totalBytes, transferredBytes),
              speedBps: transferredBytes / elapsedSec,
            });
          }
        }
      }
    } finally {
      this.cb.onTransferProgress?.(null);
    }
  }

  async streamLocalEntriesToHost(params: {
    entries: LocalTransferEntry[];
    totalBytes: number;
    mode: "clipboard_paste" | "upload_dir";
    targetDir?: string | null;
    clipboardRoot?: string | null;
    clipboardRoots?: string[];
    pasteAfterReceive?: boolean;
    label?: string;
  }) {
    const {
      entries,
      totalBytes,
      mode,
      targetDir,
      clipboardRoot,
      clipboardRoots,
      pasteAfterReceive,
      label,
    } = params;
    if (entries.length === 0) return;
    this.transferCancelled = false;
    const chunkSize = 32 * 1024;
    const startedAt = performance.now();
    let transferredBytes = 0;
    let lastReportMs = 0;
    const batchLabel = label || clipboardRoot || entries[0].rel_path;

    try {
      for (let idx = 0; idx < entries.length; idx++) {
        if (this.transferCancelled) break;
        const entry = entries[idx];
        const isLastEntry = idx + 1 === entries.length;
        const transferId = crypto.randomUUID();

        if (entry.is_dir || entry.size === 0) {
          await this.waitForControlBuffer();
          if (mode === "clipboard_paste") {
            await this.sendEncrypted({
              kind: "clipboard_file_paste",
              transfer_id: transferId,
              file_name: entry.rel_path,
              offset: 0,
              total_size: 0,
              data: "",
              is_last: true,
              paste_after_receive: Boolean(pasteAfterReceive) && isLastEntry,
              is_dir: entry.is_dir,
              clipboard_root: clipboardRoot ?? null,
              clipboard_roots: clipboardRoots ?? [],
            });
          } else {
            await this.sendEncrypted({
              kind: "file_chunk",
              transfer_id: transferId,
              file_name: entry.rel_path,
              target_dir: targetDir ?? null,
              offset: 0,
              total_size: 0,
              data: "",
              is_last: true,
              is_dir: entry.is_dir,
            });
          }
          continue;
        }

        let offset = 0;
        try {
          while (offset < entry.size && !this.transferCancelled) {
            await this.waitForControlBuffer();
            if (this.transferCancelled) break;
            const dataB64 = await readLocalFileChunk(entry.abs_path, offset, chunkSize);
            const chunkBytes = dataB64
              ? Math.floor((dataB64.length * 3) / 4) -
                (dataB64.endsWith("==") ? 2 : dataB64.endsWith("=") ? 1 : 0)
              : 0;
            if (chunkBytes === 0) {
              // EOF reached early
              if (mode === "clipboard_paste") {
                await this.sendEncrypted({
                  kind: "clipboard_file_paste",
                  transfer_id: transferId,
                  file_name: entry.rel_path,
                  offset,
                  total_size: offset,
                  data: "",
                  is_last: true,
                  paste_after_receive: Boolean(pasteAfterReceive) && isLastEntry,
                  is_dir: false,
                  clipboard_root: clipboardRoot ?? null,
                  clipboard_roots: clipboardRoots ?? [],
                });
              } else {
                await this.sendEncrypted({
                  kind: "file_chunk",
                  transfer_id: transferId,
                  file_name: entry.rel_path,
                  target_dir: targetDir ?? null,
                  offset,
                  total_size: offset,
                  data: "",
                  is_last: true,
                  is_dir: false,
                });
              }
              break;
            }
            const isLast = offset + chunkBytes >= entry.size;
            if (mode === "clipboard_paste") {
              await this.sendEncrypted({
                kind: "clipboard_file_paste",
                transfer_id: transferId,
                file_name: entry.rel_path,
                offset,
                total_size: entry.size,
                data: dataB64,
                is_last: isLast,
                paste_after_receive: Boolean(pasteAfterReceive) && isLastEntry,
                is_dir: false,
                clipboard_root: clipboardRoot ?? null,
                clipboard_roots: clipboardRoots ?? [],
              });
            } else {
              await this.sendEncrypted({
                kind: "file_chunk",
                transfer_id: transferId,
                file_name: entry.rel_path,
                target_dir: targetDir ?? null,
                offset,
                total_size: entry.size,
                data: dataB64,
                is_last: isLast,
                is_dir: false,
              });
            }
            offset += chunkBytes;
            transferredBytes += chunkBytes;

            const now = performance.now();
            if (now - lastReportMs >= 120 || isLast) {
              lastReportMs = now;
              const elapsedSec = Math.max(0.05, (now - startedAt) / 1000);
              this.cb.onTransferProgress?.({
                direction: "upload",
                label: batchLabel,
                currentFile: entry.rel_path,
                fileIndex: idx + 1,
                totalFiles: entries.length,
                transferredBytes,
                totalBytes: Math.max(totalBytes, transferredBytes),
                speedBps: transferredBytes / elapsedSec,
              });
            }
          }
        } finally {
          await closeLocalFileReader(entry.abs_path);
        }
      }
    } finally {
      this.cb.onTransferProgress?.(null);
    }
  }
}
