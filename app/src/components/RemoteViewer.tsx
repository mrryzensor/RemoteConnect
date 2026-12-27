import { useEffect, useRef, useState } from "react";
import {
  Activity,
  ChevronDown,
  ChevronUp,
  Circle,
  Clipboard,
  Download,
  Eye,
  EyeOff,
  FolderOpen,
  Hand,
  Image as ImageIcon,
  Keyboard,
  Lock,
  Maximize,
  MessageSquare,
  Mic,
  MicOff,
  Minimize2,
  Monitor,
  Moon,
  MousePointer2,
  Phone,
  PhoneOff,
  Power,
  Send,
  ShieldAlert,
  Sliders,
  Smartphone,
  Square,
  Sun,
  Terminal,
  Volume2,
  VolumeX,
  X,
  Zap,
} from "lucide-react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  expandLocalPaths,
  getLocalClipboardPaths,
  getLocalClipboardSeq,
  isTauriEnv,
  onViewerMicPcm,
  onViewerSystemKey,
  readLocalClipboardBitmap,
  readLocalClipboardText,
  saveClipboardFileToLocal,
  saveRecordingFile,
  setPhoneWindowMode,
  setViewerKeyboardGrab,
  setViewerMicMuted,
  startViewerMic,
  stopViewerMic,
  writeLocalClipboardText,
  writeLocalClipboardPaths,
} from "../lib/tauriBridge";
import { base64ToBytes, bytesToBase64 } from "../lib/crypto";
import {
  DEFAULT_PERMISSIONS,
  DEFAULT_PREFERENCES,
  formatBytes,
  type BackstageSysInfo,
  type ChatMessageItem,
  type ClipboardFileInfo,
  type CursorShape,
  type DisplayInfo,
  type FileEntry,
  type SessionPermissions,
  type TransferProgress,
  type UserPreferences,
} from "../types";
import { RemoteViewerClient } from "../lib/viewerClient";
import { BackstageModal, type BackstageTerminalEntry } from "./BackstageModal";
import { FileTransferModal } from "./FileTransferModal";
import { ToastBanner, resolveToastDuration } from "./ToastBanner";

interface AndroidRecorderBridge {
  startRecording: (fileName: string, mimeType: string) => string;
  appendChunk: (id: string, base64Chunk: string) => boolean;
  finishRecording: (id: string) => string;
  cancelRecording: (id: string) => void;
}

interface AndroidHostUiBridge {
  setImmersiveMode?: (enabled: boolean) => void;
}

interface AndroidVoiceBridge {
  startMic: () => boolean;
  stopMic: () => void;
  setMuted: (muted: boolean) => void;
}

interface AndroidClipboardBridge {
  openGboardImagePaste: () => void;
}

function getAndroidRecorder(): AndroidRecorderBridge | undefined {
  return (window as unknown as { AndroidRecorder?: AndroidRecorderBridge }).AndroidRecorder;
}

function getAndroidHostUi(): AndroidHostUiBridge | undefined {
  return (window as unknown as { AndroidHost?: AndroidHostUiBridge }).AndroidHost;
}

function getAndroidVoice(): AndroidVoiceBridge | undefined {
  return (window as unknown as { AndroidVoice?: AndroidVoiceBridge }).AndroidVoice;
}

function getAndroidClipboard(): AndroidClipboardBridge | undefined {
  return (window as unknown as { AndroidClipboard?: AndroidClipboardBridge }).AndroidClipboard;
}

interface Props {
  serverUrl: string;
  targetDeviceId: string;
  viewerName: string;
  pin?: string;
  authToken?: string | null;
  preferences?: UserPreferences;
  isActive?: boolean;
  theme: "dark" | "light";
  onToggleTheme: () => void;
  onConnected?: (info: { deviceId: string; hostName: string; pin?: string }) => void;
  onRememberPin?: (deviceId: string, pin: string) => void;
  onSaveMac?: (deviceId: string, mac: string) => void;
  onExit: (message?: string) => void;
}

export function RemoteViewer({
  serverUrl,
  targetDeviceId,
  viewerName,
  pin,
  authToken,
  preferences,
  isActive = true,
  theme,
  onToggleTheme,
  onConnected,
  onRememberPin,
  onSaveMac,
  onExit,
}: Props) {
  const effectivePrefs: UserPreferences = {
    ...DEFAULT_PREFERENCES,
    ...(preferences ?? {}),
  };
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const canvasCtxRef = useRef<CanvasRenderingContext2D | null>(null);
  const canvasRectRef = useRef<DOMRect | null>(null);
  const stageRef = useRef<HTMLDivElement>(null);
  const clientRef = useRef<RemoteViewerClient | null>(null);
  const lastMoveSentRef = useRef(0);
  const lastTouchTimeRef = useRef(0);
  const onConnectedRef = useRef(onConnected);
  onConnectedRef.current = onConnected;

  const isTouchDevice =
    typeof window !== "undefined" &&
    (/Android|iPhone|iPad|iPod/i.test(navigator.userAgent) ||
      window.matchMedia?.("(pointer: coarse)").matches);
  // A Windows touchscreen can report a coarse pointer but still has a desktop
  // clipboard and keyboard. Do not treat it as Android for file synchronization.
  const isDesktopTauri = isTauriEnv() && !/Android|iPhone|iPad|iPod/i.test(navigator.userAgent);

  const [touchMode, setTouchMode] = useState<"touch" | "cursor">(
    isTouchDevice ? "cursor" : "touch"
  );
  const [zoom, setZoom] = useState<number>(1.0);
  const [pan, setPan] = useState<{ x: number; y: number }>({ x: 0, y: 0 });
  const zoomRef = useRef<number>(1.0);
  const panRef = useRef<{ x: number; y: number }>({ x: 0, y: 0 });
  const canvasWrapRef = useRef<HTMLDivElement | null>(null);

  const clampPan = (z: number, px: number, py: number) => {
    const imeH = androidImeHeightRef.current;
    if (z <= 1.01 && imeH <= 0) return { x: 0, y: 0 };
    const baseW = fitSizeRef.current?.width || stageRef.current?.clientWidth || 800;
    const baseH = fitSizeRef.current?.height || stageRef.current?.clientHeight || 450;
    const stageW = stageRef.current?.clientWidth || baseW;
    const stageH = stageRef.current?.clientHeight || baseH;
    const maxPanX = Math.max(0, (baseW * z - stageW) / 2);
    const baseMaxPanY = Math.max(0, (baseH * z - stageH) / 2);
    // When Android soft keyboard (IME) overlays the bottom of the stage, allow panning further up
    // (more negative panY) by the exact keyboard height so the remote bottom/taskbar clears Gboard!
    const minPanY = -(baseMaxPanY + imeH + (baseH * z > stageH - imeH ? 14 : 0));
    const maxPanY = baseMaxPanY;
    return {
      x: Math.max(-maxPanX, Math.min(maxPanX, px)),
      y: Math.max(minPanY, Math.min(maxPanY, py)),
    };
  };

  const refreshCanvasRect = () => {
    if (canvasRef.current) {
      canvasRectRef.current = canvasRef.current.getBoundingClientRect();
    }
  };

  const applyTransformDom = (z: number, px: number, py: number) => {
    if (canvasWrapRef.current) {
      canvasWrapRef.current.style.transform = `translate3d(${px.toFixed(2)}px, ${py.toFixed(2)}px, 0) scale(${z.toFixed(4)})`;
    }
    canvasRectRef.current = null;
  };
  const [showSpecialKeys, setShowSpecialKeys] = useState<boolean>(false);
  const [stickyMods, setStickyMods] = useState<{
    ctrl: boolean;
    shift: boolean;
    win: boolean;
    alt: boolean;
    altGr: boolean;
  }>({ ctrl: false, shift: false, win: false, alt: false, altGr: false });
  const mobileInputRef = useRef<HTMLDivElement>(null);
  const lastSentMobileTextRef = useRef<string>("");
  const mobileComposingRef = useRef<boolean>(false);
  const [_virtualCursor, setVirtualCursor] = useState<{ x: number; y: number }>({
    x: 0.5,
    y: 0.5,
  });
  const virtualCursorRef = useRef<{ x: number; y: number }>({ x: 0.5, y: 0.5 });
  const cursorElRef = useRef<SVGSVGElement | null>(null);
  const [remoteCursorShape, setRemoteCursorShape] = useState<Exclude<CursorShape, "hidden">>("default");
  const [remoteCursorHidden, setRemoteCursorHidden] = useState(false);
  const videoSizeRef = useRef<{ w: number; h: number }>({ w: 1920, h: 1080 });
  const [remoteDims, setRemoteDims] = useState<{ w: number; h: number }>({ w: 1920, h: 1080 });
  const [phoneWindowMode, setIsPhoneWindowMode] = useState(false);
  const phoneWindowModeRef = useRef(false);
  const [fitSize, setFitSize] = useState<{ width: number; height: number } | null>(null);
  const isPortraitRemote = remoteDims.h > remoteDims.w;

  useEffect(() => {
    phoneWindowModeRef.current = phoneWindowMode;
    document.documentElement.classList.toggle("phone-window-mode", phoneWindowMode);
  }, [phoneWindowMode]);

  useEffect(() => {
    return () => {
      document.documentElement.classList.remove("phone-window-mode");
      if (phoneWindowModeRef.current) {
        void setPhoneWindowMode(false, 16 / 9);
      }
    };
  }, []);
  const fitSizeRef = useRef<{ width: number; height: number } | null>(null);
  const [, setAndroidImeOpen] = useState<boolean>(false);
  const androidImeHeightRef = useRef<number>(0);

  const recomputeFitSize = () => {
    const stage = stageRef.current;
    if (!stage) return;
    const cs = window.getComputedStyle(stage);
    const padX = (parseFloat(cs.paddingLeft) || 0) + (parseFloat(cs.paddingRight) || 0);
    const padY = (parseFloat(cs.paddingTop) || 0) + (parseFloat(cs.paddingBottom) || 0);
    const availW = Math.max(1, stage.clientWidth - padX);
    const availH = Math.max(1, stage.clientHeight - padY);
    const { w: vw, h: vh } = videoSizeRef.current;
    if (vw <= 0 || vh <= 0) return;
    const ratio = Math.min(availW / vw, availH / vh);
    const nextW = Math.max(1, Math.floor(vw * ratio));
    const nextH = Math.max(1, Math.floor(vh * ratio));
    const next = { width: nextW, height: nextH };
    fitSizeRef.current = next;
    canvasRectRef.current = null;
    setFitSize((prev) =>
      prev && prev.width === nextW && prev.height === nextH ? prev : next
    );
  };

  const updateZoom = (nextZoom: number) => {
    const clamped = Math.max(1.0, Math.min(4.0, Math.round(nextZoom * 20) / 20));
    zoomRef.current = clamped;
    const nextPan = clampPan(clamped, panRef.current.x, panRef.current.y);
    panRef.current = nextPan;
    applyTransformDom(clamped, nextPan.x, nextPan.y);
    setZoom(clamped);
    setPan(nextPan);
  };

  const [status, setStatus] = useState<
    "connecting" | "waiting_approval" | "connected" | "disconnected"
  >("connecting");
  const [stageFocused, setStageFocused] = useState(false);
  const [localEditableFocused, setLocalEditableFocused] = useState(false);
  const hookMetaHeldRef = useRef(false);
  const statusRef = useRef(status);
  statusRef.current = status;
  const pasteHandledAtRef = useRef<number>(0);
  const lastSyncedLocalSeqRef = useRef<number>(0);
  const remoteClipboardBatchRef = useRef<{ remaining: Map<string, number>; paths: string[] } | null>(null);
  const unicodeKeysRef = useRef<Set<string>>(new Set());
  const [statusDetail, setStatusDetail] = useState("Iniciando conexión...");
  const [retryPin, setRetryPin] = useState(pin || "");
  const [showRetryPin, setShowRetryPin] = useState(false);
  const [rememberRetryPin, setRememberRetryPin] = useState(true);
  const activePinRef = useRef<string | undefined>(pin);
  const rememberPinRef = useRef<boolean>(true);
  const [hostName, setHostName] = useState(targetDeviceId);
  const [displays, setDisplays] = useState<DisplayInfo[]>([]);
  const [permissions, setPermissions] = useState<SessionPermissions>({
    ...DEFAULT_PERMISSIONS,
  });
  const [selectedDisplay, setSelectedDisplay] = useState(0);
  const [fps, setFps] = useState(effectivePrefs.default_fps);
  const [bitrateKbps, setBitrateKbps] = useState(effectivePrefs.default_bitrate_kbps);
  const [scale, setScale] = useState(effectivePrefs.default_scale);
  const [liveFps, setLiveFps] = useState(0);
  const [liveKbps, setLiveKbps] = useState(0);
  const [rttMs, setRttMs] = useState<number | null>(null);
  const [transportMode, setTransportMode] = useState<"p2p" | "relay" | "unknown" | "connecting">("connecting");
  const [isLanP2p, setIsLanP2p] = useState(false);
  const userAdjustedQualityRef = useRef(false);
  const [audioMuted, setAudioMuted] = useState(effectivePrefs.mute_audio_on_connect);
  const audioMutedRef = useRef(effectivePrefs.mute_audio_on_connect);
  const [voiceCallActive, setVoiceCallActive] = useState(false);
  const [voiceMicMuted, setVoiceMicMuted] = useState(false);
  const [voiceCallSeconds, setVoiceCallSeconds] = useState(0);
  const wasAudioMutedBeforeCallRef = useRef(false);
  const voiceCallActiveRef = useRef(false);

  // Optional P2P chat drawer state
  const [chatOpen, setChatOpen] = useState(false);
  const [chatMessages, setChatMessages] = useState<ChatMessageItem[]>([]);
  const [chatInput, setChatInput] = useState("");
  const [unreadChat, setUnreadChat] = useState(0);
  const chatOpenRef = useRef(false);
  const chatEndRef = useRef<HTMLDivElement | null>(null);
  const [showSettings, setShowSettings] = useState(false);
  const [isFullscreen, setIsFullscreen] = useState(false);
  const autoLandscapeFsRef = useRef(false);
  const [toolbarRevealed, setToolbarRevealed] = useState(false);
  const [androidMenuMinimized, setAndroidMenuMinimized] = useState(false);
  const [fabOpen, setFabOpen] = useState(false);
  const hideToolbarTimerRef = useRef<number | null>(null);

  // Local-only session recording (never sent to or stored on server)
  const recorderRef = useRef<MediaRecorder | null>(null);
  const recordedChunksRef = useRef<Blob[]>([]);
  const androidRecIdRef = useRef<string | null>(null);
  const androidRecQueueRef = useRef<Promise<void>>(Promise.resolve());
  const [isRecording, setIsRecording] = useState(false);
  const [recordSeconds, setRecordSeconds] = useState(0);

  // Remote Ctrl+C copied files notification
  const [remoteCopiedFiles, setRemoteCopiedFiles] = useState<ClipboardFileInfo[]>([]);
  const [viewerToast, setViewerToast] = useState<string | null>(null);
  const viewerToastTimerRef = useRef<number | null>(null);
  const toastPrefsRef = useRef<UserPreferences>(effectivePrefs);
  toastPrefsRef.current = effectivePrefs;

  // File manager state
  const [showFiles, setShowFiles] = useState(false);
  const showFilesRef = useRef(false);
  showFilesRef.current = showFiles;
  const [currentPath, setCurrentPath] = useState("");
  const currentPathRef = useRef("");
  currentPathRef.current = currentPath;
  const [parentPath, setParentPath] = useState<string | null>(null);
  const [entries, setEntries] = useState<FileEntry[]>([]);
  const [fileError, setFileError] = useState<string | null>(null);
  const [fileStatus, setFileStatus] = useState<string | null>(null);
  const [transferProgress, setTransferProgress] = useState<TransferProgress | null>(null);
  const permissionsRef = useRef<SessionPermissions>(permissions);
  permissionsRef.current = permissions;

  // Backstage, Privacy Screen & Remote Reboot state
  const [showBackstage, setShowBackstage] = useState(false);
  const [backstageSysInfo, setBackstageSysInfo] = useState<BackstageSysInfo | null>(null);
  const [backstageLoading, setBackstageLoading] = useState(false);
  const backstageTimeoutRef = useRef<number | null>(null);
  const [backstageEntries, setBackstageEntries] = useState<BackstageTerminalEntry[]>([]);
  const [backstageBanner, setBackstageBanner] = useState<{ ok: boolean; message: string } | null>(null);
  const [privacyEnabled, setPrivacyEnabled] = useState(false);
  const [showRebootMenu, setShowRebootMenu] = useState(false);
  const rebootReconnectingRef = useRef(false);
  const rebootRetryTimerRef = useRef<number | null>(null);
  const onSaveMacRef = useRef(onSaveMac);
  onSaveMacRef.current = onSaveMac;

  const flashToast = (msg: string) => {
    if (viewerToastTimerRef.current !== null) {
      window.clearTimeout(viewerToastTimerRef.current);
      viewerToastTimerRef.current = null;
    }
    setViewerToast(msg);
    const duration = resolveToastDuration(toastPrefsRef.current);
    viewerToastTimerRef.current = window.setTimeout(() => {
      viewerToastTimerRef.current = null;
      setViewerToast(null);
    }, duration);
  };

  useEffect(() => {
    let framesInSecond = 0;
    let bytesInSecond = 0;
    const statsTimer = window.setInterval(() => {
      setLiveFps(framesInSecond);
      setLiveKbps(Math.round((bytesInSecond * 8) / 1000));
      framesInSecond = 0;
      bytesInSecond = 0;
    }, 1000);

    const client = new RemoteViewerClient({
      onStatus: (st, detail) => {
        if (st === "disconnected" && rebootReconnectingRef.current) {
          setStatus("connecting");
          setStatusDetail("Reiniciando equipo remoto... reconectando automáticamente a la pantalla de bloqueo...");
          if (rebootRetryTimerRef.current !== null) {
            window.clearTimeout(rebootRetryTimerRef.current);
          }
          rebootRetryTimerRef.current = window.setTimeout(() => {
            if (!rebootReconnectingRef.current || !clientRef.current) return;
            void clientRef.current.connect({
              serverUrl,
              targetDeviceId,
              viewerName,
              pin: activePinRef.current,
              authToken,
              turnUrls: effectivePrefs.turn_urls,
              turnUsername: effectivePrefs.turn_username,
              turnCredential: effectivePrefs.turn_credential,
              forceTurnRelay: effectivePrefs.force_turn_relay,
            });
          }, 4000);
          return;
        }
        setStatus(st);
        if (detail) setStatusDetail(detail);
        if (st === "connected") {
          recomputeFitSize();
        }
      },
      onSessionReady: (info) => {
        if (rebootReconnectingRef.current) {
          rebootReconnectingRef.current = false;
          if (rebootRetryTimerRef.current !== null) {
            window.clearTimeout(rebootRetryTimerRef.current);
            rebootRetryTimerRef.current = null;
          }
          flashToast("Reconectado automáticamente tras el reinicio");
        }
        setPrivacyEnabled(false);
        setHostName(info.hostName);
        setDisplays(info.displays);
        setPermissions(info.permissions);
        // Persist device immediately upon approval/connection (never wait until disconnect)
        void onConnectedRef.current?.({
          deviceId: targetDeviceId,
          hostName: info.hostName,
          pin: rememberPinRef.current ? activePinRef.current : undefined,
        });
        stageRef.current?.focus();
        client.setAudioMuted(effectivePrefs.mute_audio_on_connect);
        client.sendStreamConfig(
          effectivePrefs.default_fps,
          effectivePrefs.default_bitrate_kbps,
          0,
          effectivePrefs.default_scale,
          isTouchDevice && touchMode === "cursor"
        );
      },
      onVideoFrame: (frame: VideoFrame) => {
        framesInSecond++;
        const canvas = canvasRef.current;
        if (!canvas) {
          frame.close();
          return;
        }
        const w = frame.displayWidth;
        const h = frame.displayHeight;
        if (canvas.width !== w || canvas.height !== h) {
          canvas.width = w;
          canvas.height = h;
          videoSizeRef.current = { w, h };
          setRemoteDims({ w, h });
          recomputeFitSize();
          canvasCtxRef.current =
            canvas.getContext("2d", { alpha: false, desynchronized: true }) ??
            canvas.getContext("2d", { alpha: false }) ??
            canvas.getContext("2d");
        }
        if (!canvasCtxRef.current) {
          canvasCtxRef.current =
            canvas.getContext("2d", { alpha: false, desynchronized: true }) ??
            canvas.getContext("2d", { alpha: false }) ??
            canvas.getContext("2d");
        }
        canvasCtxRef.current?.drawImage(frame, 0, 0, w, h);
        frame.close();
      },
      onBitmapFrame: (bitmap, width, height) => {
        framesInSecond++;
        const canvas = canvasRef.current;
        if (!canvas) {
          bitmap.close();
          return;
        }
        if (canvas.width !== width || canvas.height !== height) {
          canvas.width = width;
          canvas.height = height;
          videoSizeRef.current = { w: width, h: height };
          setRemoteDims({ w: width, h: height });
          recomputeFitSize();
          canvasCtxRef.current =
            canvas.getContext("2d", { alpha: false, desynchronized: true }) ??
            canvas.getContext("2d", { alpha: false }) ??
            canvas.getContext("2d");
        }
        if (!canvasCtxRef.current) {
          canvasCtxRef.current =
            canvas.getContext("2d", { alpha: false, desynchronized: true }) ??
            canvas.getContext("2d", { alpha: false }) ??
            canvas.getContext("2d");
        }
        canvasCtxRef.current?.drawImage(bitmap, 0, 0);
        bitmap.close();
      },
      onDecoderError: (msg) => {
        flashToast(msg);
      },
      onTransportChange: (mode, isLan) => {
        setTransportMode(mode);
        const lan = Boolean(isLan);
        setIsLanP2p(mode === "p2p" && lan);
        if (mode === "p2p" && lan && !userAdjustedQualityRef.current) {
          // Red local (LAN): 60 FPS + 8 Mbps con control de tasa estricto (fluidez máxima sin bufferbloat)
          const lanFps = 60;
          setFps(lanFps);
          setBitrateKbps(8000);
          setScale(1.0);
          clientRef.current?.sendStreamConfig(
            lanFps,
            8000,
            0,
            1.0,
            isTouchDevice && touchMode === "cursor"
          );
          flashToast("Red local (LAN) detectada — 60 FPS fluido (8 Mbps) activado");
        } else if (mode === "p2p" && !lan) {
          flashToast("Conexión directa P2P activa (latencia mínima)");
        } else if (mode === "relay") {
          flashToast("Conexión mediante servidor TURN");
        }
      },
      onMetrics: (m) => {
        if (m.rttMs !== undefined) setRttMs(m.rttMs);
        if (m.bytesReceived !== undefined) bytesInSecond += m.bytesReceived;
      },
      onClipboard: (text) => {
        if (!text) return;
        const writeBrowserFallback = () => {
          if (navigator.clipboard?.writeText) {
            navigator.clipboard.writeText(text).catch(() => { });
          }
        };
        if (isTauriEnv()) {
          void writeLocalClipboardText(text).then(async (ok) => {
            if (!ok) writeBrowserFallback();
            const seq = await getLocalClipboardSeq();
            if (seq > 0) lastSyncedLocalSeqRef.current = seq;
          });
        } else {
          writeBrowserFallback();
        }
        flashToast("Texto copiado del equipo remoto listo (Ctrl+V)");
      },
      onClipboardFiles: (files) => {
        setRemoteCopiedFiles(files);
        // Download all copied roots and restore the entire selection on the local clipboard.
        if (
          isDesktopTauri &&
          files.length > 0 &&
          permissionsRef.current.allow_file_transfer
        ) {
          if (files.length > 1) {
            const remaining = new Map<string, number>();
            for (const file of files) remaining.set(file.name, (remaining.get(file.name) ?? 0) + 1);
            remoteClipboardBatchRef.current = { remaining, paths: [] };
          } else {
            remoteClipboardBatchRef.current = null;
          }
          files.forEach((f) => client.requestFileDownload(f.path));
          const isRemoteImg =
            files.length === 1 && files[0].name === "remote-clipboard-image.bmp";
          flashToast(
            isRemoteImg
              ? "Sincronizando imagen copiada del equipo remoto..."
              : files.length === 1
                ? `Sincronizando archivo copiado (${files[0].name})...`
                : `Sincronizando ${files.length} archivos copiados...`
          );
        }
      },
      onFileList: (data) => {
        setCurrentPath(data.currentPath);
        setParentPath(data.parentPath);
        setEntries(data.entries);
        setFileError(data.error);
      },
      shouldCopyDownloadToClipboard: (label) =>
        !remoteClipboardBatchRef.current?.remaining.has(label),
      onFileSavedToLocal: (savedPath, label) => {
        const batch = remoteClipboardBatchRef.current;
        const count = batch?.remaining.get(label) ?? 0;
        if (batch && count > 0) {
          batch.paths.push(savedPath);
          if (count === 1) batch.remaining.delete(label);
          else batch.remaining.set(label, count - 1);
          if (batch.remaining.size === 0) {
            remoteClipboardBatchRef.current = null;
            void writeLocalClipboardPaths(batch.paths).then(async (ok) => {
              if (!ok) { flashToast("No se pudieron copiar los archivos al portapapeles local"); return; }
              const seq = await getLocalClipboardSeq();
              if (seq > 0) lastSyncedLocalSeqRef.current = seq;
              flashToast(`${batch.paths.length} elementos listos para pegar`);
            });
          }
          return;
        }
        if (isTauriEnv()) {
          void getLocalClipboardSeq().then((seq) => {
            if (seq > 0) lastSyncedLocalSeqRef.current = seq;
          });
        }
        if (label === "remote-clipboard-image.bmp") {
          flashToast("Imagen copiada del equipo remoto lista (Ctrl+V)");
        } else {
          flashToast(`Listo para pegar (Ctrl+V): ${label} • Guardado en: ${savedPath}`);
        }
      },
      onTransferProgress: (progress) => {
        setTransferProgress(progress);
      },
      onFileDownloadComplete: (fileName, blob) => {
        if (isTauriEnv()) {
          void blob
            .arrayBuffer()
            .then((ab) =>
              saveClipboardFileToLocal(fileName, bytesToBase64(new Uint8Array(ab)), true)
            )
            .then((savedPath) => {
              flashToast(`Archivo listo para pegar (Ctrl+V) • Guardado en: ${savedPath}`);
            })
            .catch(() => {
              const url = URL.createObjectURL(blob);
              const a = document.createElement("a");
              a.href = url;
              a.download = fileName;
              a.click();
              URL.revokeObjectURL(url);
              flashToast(`Archivo recibido: ${fileName}`);
            });
          return;
        }
        const url = URL.createObjectURL(blob);
        const a = document.createElement("a");
        a.href = url;
        a.download = fileName;
        a.click();
        URL.revokeObjectURL(url);
        flashToast(`Archivo recibido: ${fileName}`);
      },
      onFileStatus: (_ok, message) => {
        setFileStatus(message);
        flashToast(message);
        window.setTimeout(() => setFileStatus(null), 5000);
      },
      onVoiceCallControl: (action) => {
        if (action === "start" || action === "accept") {
          void beginViewerVoiceCall(false);
        } else if (action === "end") {
          endViewerVoiceCall(false);
        }
      },
      onChatMessage: (msg) => {
        setChatMessages((prev) => [
          ...prev.slice(-80),
          {
            id: `${msg.timestamp}-${Math.random().toString(36).slice(2, 7)}`,
            sender: msg.sender,
            text: msg.text,
            timestamp: msg.timestamp,
            isSelf: false,
          },
        ]);
        if (!chatOpenRef.current) {
          setUnreadChat((n) => n + 1);
        }
      },
      onPrivacyScreenState: (enabled) => {
        setPrivacyEnabled(enabled);
        flashToast(
          enabled
            ? "Pantalla de privacidad activada (monitor físico oscurecido)"
            : "Pantalla de privacidad desactivada"
        );
      },
      onCursorShape: (shape) => {
        if (!isTouchDevice) return;
        const validShapes: ReadonlySet<string> = new Set([
          "default",
          "text",
          "pointer",
          "wait",
          "progress",
          "crosshair",
          "move",
          "ew-resize",
          "ns-resize",
          "nwse-resize",
          "nesw-resize",
          "not-allowed",
          "help",
          "hidden",
        ]);
        if (!validShapes.has(shape)) {
          setRemoteCursorHidden(false);
          setRemoteCursorShape("default");
          return;
        }
        if (shape === "hidden") {
          setRemoteCursorHidden(true);
          return;
        }
        setRemoteCursorHidden(false);
        setRemoteCursorShape((prev) => (prev === shape ? prev : shape));
      },
      onBackstageExecResult: (res) => {
        setBackstageEntries((prev) =>
          prev.map((entry) =>
            entry.id === res.request_id
              ? {
                ...entry,
                stdout: res.stdout,
                stderr: res.stderr,
                exitCode: res.exit_code,
                running: false,
              }
              : entry
          )
        );
      },
      onBackstageSysInfo: (info) => {
        if (backstageTimeoutRef.current !== null) {
          window.clearTimeout(backstageTimeoutRef.current);
          backstageTimeoutRef.current = null;
        }
        setBackstageSysInfo(info);
        setBackstageLoading(false);
        setBackstageBanner(null);
        if (info.mac_addresses.length > 0) {
          onSaveMacRef.current?.(targetDeviceId, info.mac_addresses[0]);
        }
      },
      onBackstageActionResult: (ok, message) => {
        setBackstageBanner({ ok, message });
        flashToast(message);
        window.setTimeout(() => setBackstageBanner(null), 5000);
      },
    });

    clientRef.current = client;
    void client.connect({
      serverUrl,
      targetDeviceId,
      viewerName,
      pin: activePinRef.current,
      authToken,
      turnUrls: effectivePrefs.turn_urls,
      turnUsername: effectivePrefs.turn_username,
      turnCredential: effectivePrefs.turn_credential,
      forceTurnRelay: effectivePrefs.force_turn_relay,
    });

    return () => {
      window.clearInterval(statsTimer);
      rebootReconnectingRef.current = false;
      if (rebootRetryTimerRef.current !== null) {
        window.clearTimeout(rebootRetryTimerRef.current);
      }
      if (hideToolbarTimerRef.current !== null) {
        window.clearTimeout(hideToolbarTimerRef.current);
      }
      if (viewerToastTimerRef.current !== null) {
        window.clearTimeout(viewerToastTimerRef.current);
      }
      cancelPendingMove();
      if (isTauriEnv()) {
        getCurrentWindow().setFullscreen(false).catch(() => { });
      } else if (document.fullscreenElement) {
        document.exitFullscreen().catch(() => { });
      }
      if (recorderRef.current && recorderRef.current.state !== "inactive") {
        recorderRef.current.stop();
      }
      client.disconnect();
      clientRef.current = null;
    };
  }, [serverUrl, targetDeviceId, viewerName, authToken]);

  // If the user started without a PIN (waiting_approval / disconnected) and then submits
  // a PIN/password from Home for this same device tab, reconnect immediately with the new PIN!
  useEffect(() => {
    const cleanPin = pin?.trim() || undefined;
    if (!cleanPin || cleanPin === activePinRef.current) return;
    activePinRef.current = cleanPin;
    setRetryPin(cleanPin);
    if (
      (statusRef.current === "waiting_approval" || statusRef.current === "disconnected") &&
      clientRef.current
    ) {
      clientRef.current.disconnect();
      setStatus("connecting");
      setStatusDetail("Verificando PIN/contraseña...");
      void clientRef.current.connect({
        serverUrl,
        targetDeviceId,
        viewerName,
        pin: cleanPin,
        authToken,
        turnUrls: effectivePrefs.turn_urls,
        turnUsername: effectivePrefs.turn_username,
        turnCredential: effectivePrefs.turn_credential,
        forceTurnRelay: effectivePrefs.force_turn_relay,
      });
    }
  }, [pin, serverUrl, targetDeviceId, viewerName, authToken]);

  useEffect(() => {
    const onFsChange = () => {
      const active = Boolean(document.fullscreenElement);
      if (!isTauriEnv() || active) {
        setIsFullscreen(active);
      }
      setShowSettings(false);
      setToolbarRevealed(false);
    };
    document.addEventListener("fullscreenchange", onFsChange);
    return () => document.removeEventListener("fullscreenchange", onFsChange);
  }, []);

  // Auto-enter fullscreen on Android/touch when rotated to landscape, and exit when returning to portrait
  useEffect(() => {
    if (!isTouchDevice) return;
    const syncOrientation = () => {
      const isLandscape = window.innerWidth > window.innerHeight;
      if (isLandscape) {
        autoLandscapeFsRef.current = true;
        setIsFullscreen(true);
        setShowSettings(false);
        setToolbarRevealed(false);
      } else if (autoLandscapeFsRef.current) {
        autoLandscapeFsRef.current = false;
        setIsFullscreen(false);
      }
    };
    syncOrientation();
    window.addEventListener("resize", syncOrientation);
    window.addEventListener("orientationchange", syncOrientation);
    return () => {
      window.removeEventListener("resize", syncOrientation);
      window.removeEventListener("orientationchange", syncOrientation);
    };
  }, [isTouchDevice]);

  // Sync native Android immersive mode (hide/show status & navigation bars) with fullscreen state
  useEffect(() => {
    getAndroidHostUi()?.setImmersiveMode?.(isFullscreen);
    return () => {
      getAndroidHostUi()?.setImmersiveMode?.(false);
    };
  }, [isFullscreen]);

  // Keep refs in sync + voice call timer + native mic PCM listeners (Desktop cpal & Android AudioRecord)
  useEffect(() => {
    audioMutedRef.current = audioMuted;
  }, [audioMuted]);

  useEffect(() => {
    chatOpenRef.current = chatOpen;
    if (chatOpen) setUnreadChat(0);
  }, [chatOpen]);

  useEffect(() => {
    chatEndRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [chatMessages, chatOpen]);

  useEffect(() => {
    if (!voiceCallActive) {
      setVoiceCallSeconds(0);
      return;
    }
    const id = window.setInterval(() => setVoiceCallSeconds((s) => s + 1), 1000);
    return () => window.clearInterval(id);
  }, [voiceCallActive]);

  useEffect(() => {
    let unlistenMic: (() => void) | undefined;
    void onViewerMicPcm((chunk) => {
      if (!voiceCallActiveRef.current) return;
      clientRef.current?.sendVoicePcm(
        chunk.sample_rate,
        chunk.channels,
        base64ToBytes(chunk.pcm_b64)
      );
    }).then((fn) => {
      unlistenMic = fn;
    });

    const w = window as unknown as {
      __onAndroidMicPcm?: (b64: string) => void;
      __onAndroidImagePaste?: (fileName: string, mimeType: string, b64: string) => void;
      __onAndroidImeVisible?: (visible: boolean, imeDp?: number) => void;
    };
    const closeAndroidKeyboardInternal = () => {
      const el = mobileInputRef.current;
      if (!el) return;
      el.textContent = "";
      lastSentMobileTextRef.current = "";
      mobileComposingRef.current = false;
      el.contentEditable = "false";
      el.setAttribute("inputmode", "none");
      el.tabIndex = -1;
      el.blur();
    };

    w.__onAndroidImeVisible = (visible: boolean, imeDp?: number) => {
      const open = Boolean(visible);
      const h = open ? Math.max(0, Math.round(Number(imeDp) || 0)) : 0;
      androidImeHeightRef.current = h;
      setAndroidImeOpen(open);
      if (open) {
        setShowSpecialKeys(false);
      } else {
        // Disarm & blur the hidden mobile input so tapping the canvas NEVER re-opens the keyboard!
        closeAndroidKeyboardInternal();
        // Re-clamp pan smoothly when keyboard closes
        const clamped = clampPan(zoomRef.current, panRef.current.x, panRef.current.y);
        panRef.current = clamped;
        applyTransformDom(zoomRef.current, clamped.x, clamped.y);
        setPan(clamped);
      }
    };
    w.__onAndroidMicPcm = (b64: string) => {
      if (!voiceCallActiveRef.current) return;
      clientRef.current?.sendVoicePcm(16000, 1, base64ToBytes(b64));
    };
    w.__onAndroidImagePaste = (fileName: string, mimeType: string, b64: string) => {
      try {
        const bytes = base64ToBytes(b64);
        const ab = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer;
        const file = new File([ab], fileName || `gboard-image-${Date.now()}.png`, {
          type: mimeType || "image/png",
        });
        flashToast(`Pegando imagen en la PC remota (${file.name})...`);
        void clientRef.current?.pasteFileToHost(file, true);
      } catch {
        flashToast("No se pudo leer la imagen del portapapeles");
      }
    };

    return () => {
      unlistenMic?.();
      delete w.__onAndroidMicPcm;
      delete w.__onAndroidImagePaste;
      delete w.__onAndroidImeVisible;
      if (voiceCallActiveRef.current) {
        voiceCallActiveRef.current = false;
        void stopViewerMic();
        getAndroidVoice()?.stopMic();
      }
    };
  }, []);

  const beginViewerVoiceCall = async (notifyRemote: boolean) => {
    if (voiceCallActiveRef.current) return;
    voiceCallActiveRef.current = true;
    setVoiceCallActive(true);
    setVoiceMicMuted(false);

    // Anti-echo: automatically mute remote PC system audio while in voice call
    wasAudioMutedBeforeCallRef.current = audioMutedRef.current;
    if (!audioMutedRef.current) {
      setAudioMuted(true);
      clientRef.current?.setAudioMuted(true);
    }

    const androidVoice = getAndroidVoice();
    if (androidVoice) {
      androidVoice.startMic();
    } else if (isTauriEnv()) {
      await startViewerMic();
    }

    if (notifyRemote) {
      clientRef.current?.sendVoiceControl("start");
    }
    flashToast("Llamada P2P activa — audio del equipo silenciado (anti-eco)");
  };

  const endViewerVoiceCall = (notifyRemote: boolean) => {
    if (!voiceCallActiveRef.current) return;
    voiceCallActiveRef.current = false;
    setVoiceCallActive(false);
    setVoiceMicMuted(false);

    getAndroidVoice()?.stopMic();
    void stopViewerMic();

    // Restore remote PC system audio state to what it was before the call
    const prevMuted = wasAudioMutedBeforeCallRef.current;
    setAudioMuted(prevMuted);
    clientRef.current?.setAudioMuted(prevMuted);

    if (notifyRemote) {
      clientRef.current?.sendVoiceControl("end");
    }
    flashToast("Llamada de voz finalizada");
  };

  const toggleViewerVoiceMic = () => {
    const nextMuted = !voiceMicMuted;
    setVoiceMicMuted(nextMuted);
    getAndroidVoice()?.setMuted(nextMuted);
    void setViewerMicMuted(nextMuted);
  };

  const handleSendViewerChat = (e: React.FormEvent) => {
    e.preventDefault();
    const text = chatInput.trim();
    if (!text) return;
    const now = Date.now();
    clientRef.current?.sendChatMessage(viewerName, text);
    setChatMessages((prev) => [
      ...prev.slice(-80),
      {
        id: `${now}-self`,
        sender: viewerName,
        text,
        timestamp: now,
        isSelf: true,
      },
    ]);
    setChatInput("");
  };

  useEffect(() => {
    const stage = stageRef.current;
    if (!stage) return;
    recomputeFitSize();
    const ro = new ResizeObserver(() => recomputeFitSize());
    ro.observe(stage);
    const onResize = () => recomputeFitSize();
    window.addEventListener("resize", onResize);
    window.addEventListener("orientationchange", onResize);
    return () => {
      ro.disconnect();
      window.removeEventListener("resize", onResize);
      window.removeEventListener("orientationchange", onResize);
    };
  }, [isFullscreen, showSpecialKeys, showSettings]);

  useEffect(() => {
    if (hideToolbarTimerRef.current !== null) {
      window.clearTimeout(hideToolbarTimerRef.current);
      hideToolbarTimerRef.current = null;
    }
    if (isFullscreen) {
      setShowSettings(false);
      setToolbarRevealed(false);
    } else {
      setToolbarRevealed(false);
    }
  }, [isFullscreen]);

  useEffect(() => {
    if (!isRecording) {
      setRecordSeconds(0);
      return;
    }
    const id = window.setInterval(() => setRecordSeconds((s) => s + 1), 1000);
    return () => window.clearInterval(id);
  }, [isRecording]);

  const toggleRecording = () => {
    if (isRecording) {
      if (recorderRef.current && recorderRef.current.state !== "inactive") {
        recorderRef.current.stop();
      }
      setIsRecording(false);
      return;
    }

    const canvas = canvasRef.current;
    if (!canvas || canvas.width === 0) {
      flashToast("Espera a que cargue el video para iniciar la grabación local");
      return;
    }

    try {
      const videoStream = canvas.captureStream(Math.min(30, Math.max(15, fps)));
      const tracks: MediaStreamTrack[] = [...videoStream.getVideoTracks()];
      const audioStream = clientRef.current?.getAudioStream();
      const audioTracks = audioStream ? audioStream.getAudioTracks() : [];
      if (audioTracks.length > 0) {
        tracks.push(...audioTracks);
      }
      const combined = new MediaStream(tracks);
      const hasAudio = audioTracks.length > 0;
      const candidates = hasAudio
        ? [
          "video/webm;codecs=vp8,opus",
          "video/webm;codecs=vp9,opus",
          "video/webm",
          "video/mp4",
        ]
        : [
          "video/webm;codecs=vp8",
          "video/webm;codecs=vp9",
          "video/mp4",
          "video/webm",
        ];
      const chosenMime =
        typeof MediaRecorder !== "undefined"
          ? candidates.find((m) => MediaRecorder.isTypeSupported(m)) || ""
          : "";

      let recorder: MediaRecorder;
      try {
        recorder = chosenMime
          ? new MediaRecorder(combined, { mimeType: chosenMime })
          : new MediaRecorder(combined);
      } catch {
        recorder = new MediaRecorder(combined);
      }

      const actualMime = recorder.mimeType || chosenMime || "video/webm";
      const ext = actualMime.includes("mp4") ? "mp4" : "webm";
      const stamp = new Date().toISOString().replace(/[:.]/g, "-").slice(0, 19);
      const safeHost = hostName.replace(/[^a-zA-Z0-9_-]/g, "_");
      const fileName = `RemoteConnect-${safeHost}-${stamp}.${ext}`;

      const androidRec = getAndroidRecorder();
      androidRecIdRef.current = null;
      androidRecQueueRef.current = Promise.resolve();
      recordedChunksRef.current = [];

      if (androidRec) {
        const recId = androidRec.startRecording(fileName, actualMime);
        if (recId.startsWith("ERR:")) {
          flashToast(recId.slice(4));
          return;
        }
        androidRecIdRef.current = recId;
      }

      recorder.ondataavailable = (ev) => {
        if (!ev.data || ev.data.size === 0) return;
        const recId = androidRecIdRef.current;
        if (androidRec && recId) {
          const chunkBlob = ev.data;
          androidRecQueueRef.current = androidRecQueueRef.current
            .then(async () => {
              const bytes = new Uint8Array(await chunkBlob.arrayBuffer());
              androidRec.appendChunk(recId, bytesToBase64(bytes));
            })
            .catch(() => { });
        } else {
          recordedChunksRef.current.push(ev.data);
        }
      };

      recorder.onstop = async () => {
        const recId = androidRecIdRef.current;
        androidRecIdRef.current = null;
        if (androidRec && recId) {
          await androidRecQueueRef.current;
          const result = androidRec.finishRecording(recId);
          if (result.startsWith("ERR:")) {
            flashToast(result.slice(4));
          } else {
            flashToast(`Grabación guardada en: ${result}`);
          }
          return;
        }

        const blob = new Blob(recordedChunksRef.current, { type: actualMime });
        if (isTauriEnv()) {
          try {
            const bytes = new Uint8Array(await blob.arrayBuffer());
            const savedPath = await saveRecordingFile(fileName, bytesToBase64(bytes));
            flashToast(`Grabación guardada en: ${savedPath}`);
            return;
          } catch {
            // Fallback to browser download if native save fails
          }
        }

        const url = URL.createObjectURL(blob);
        const a = document.createElement("a");
        a.href = url;
        a.download = fileName;
        a.click();
        URL.revokeObjectURL(url);
        flashToast("Grabación guardada localmente");
      };

      recorder.start(1000);
      recorderRef.current = recorder;
      setIsRecording(true);
      flashToast(
        androidRec
          ? "Grabando sesión en Movies/RemoteConnect (solo en este dispositivo)"
          : "Grabando sesión localmente (nunca se guarda en el servidor)"
      );
    } catch {
      flashToast("No se pudo iniciar la grabación local en este dispositivo");
    }
  };

  const formatRecTime = (secs: number) => {
    const m = String(Math.floor(secs / 60)).padStart(2, "0");
    const s = String(secs % 60).padStart(2, "0");
    return `${m}:${s}`;
  };

  const applyStreamConfig = (
    nextFps: number,
    nextBitrateKbps: number,
    nextDisplay: number,
    nextScale: number,
    nextShowCursor?: boolean
  ) => {
    setFps(nextFps);
    setBitrateKbps(nextBitrateKbps);
    setSelectedDisplay(nextDisplay);
    setScale(nextScale);
    const cursorFlag =
      nextShowCursor !== undefined ? nextShowCursor : isTouchDevice && touchMode === "cursor";
    clientRef.current?.sendStreamConfig(
      nextFps,
      nextBitrateKbps,
      nextDisplay,
      nextScale,
      cursorFlag
    );
  };

  const getNormalizedCoords = (e: React.MouseEvent<HTMLCanvasElement>) => {
    let rect = canvasRectRef.current;
    if (!rect || rect.width <= 0 || rect.height <= 0) {
      rect = e.currentTarget.getBoundingClientRect();
      canvasRectRef.current = rect;
    }
    const x = Math.max(0, Math.min(1, (e.clientX - rect.left) / rect.width));
    const y = Math.max(0, Math.min(1, (e.clientY - rect.top) / rect.height));
    return { x, y };
  };

  const mapMouseButton = (btn: number): "left" | "right" | "middle" => {
    if (btn === 2) return "right";
    if (btn === 1) return "middle";
    return "left";
  };

  const pendingMoveRef = useRef<{ x: number; y: number } | null>(null);
  const pendingMoveRafRef = useRef<number | null>(null);

  const cancelPendingMove = () => {
    if (pendingMoveRafRef.current !== null) {
      window.cancelAnimationFrame(pendingMoveRafRef.current);
      pendingMoveRafRef.current = null;
    }
    pendingMoveRef.current = null;
  };

  const scheduleMouseMove = (x: number, y: number) => {
    const client = clientRef.current;
    if (!client) return;
    // 2ms (~500Hz) over dedicated unordered/unreliable UDP binary channel; 5ms fallback on reliable control.
    // Uses requestAnimationFrame for trailing-edge flush (zero setTimeout 4-15ms Windows timer jitter!).
    const minInterval = client.isFastInputReady() ? 2 : 5;
    const now = performance.now();
    const elapsed = now - lastMoveSentRef.current;
    if (elapsed >= minInterval) {
      cancelPendingMove();
      lastMoveSentRef.current = now;
      client.sendMouseMove(x, y);
    } else {
      pendingMoveRef.current = { x, y };
      if (pendingMoveRafRef.current === null) {
        pendingMoveRafRef.current = window.requestAnimationFrame(() => {
          pendingMoveRafRef.current = null;
          const pos = pendingMoveRef.current;
          if (pos) {
            pendingMoveRef.current = null;
            lastMoveSentRef.current = performance.now();
            clientRef.current?.sendMouseMove(pos.x, pos.y);
          }
        });
      }
    }
  };

  const handlePointerMove = (e: React.PointerEvent<HTMLCanvasElement>) => {
    if (e.pointerType !== "mouse" && e.pointerType !== "pen") return;
    if (!permissions.allow_input) return;
    if (isTouchDevice && touchMode === "cursor") return;
    if (performance.now() - lastTouchTimeRef.current < 1000) return;
    const { x, y } = getNormalizedCoords(e);
    scheduleMouseMove(x, y);
  };

  const handleMouseDown = (e: React.MouseEvent<HTMLCanvasElement>) => {
    if (isTouchDevice && touchMode === "cursor") return;
    if (performance.now() - lastTouchTimeRef.current < 1000) return; // ignore synthetic mouse after touch
    e.preventDefault();
    clientRef.current?.resumeAudio();
    stageRef.current?.focus();
    if (!permissions.allow_input) return;
    cancelPendingMove();
    refreshCanvasRect();
    const { x, y } = getNormalizedCoords(e);
    clientRef.current?.sendMouseButton(mapMouseButton(e.button), true, x, y);
  };

  const handleMouseUp = (e: React.MouseEvent<HTMLCanvasElement>) => {
    if (isTouchDevice && touchMode === "cursor") return;
    if (performance.now() - lastTouchTimeRef.current < 1000) return; // ignore synthetic mouse after touch
    e.preventDefault();
    if (!permissions.allow_input) return;
    cancelPendingMove();
    const { x, y } = getNormalizedCoords(e);
    clientRef.current?.sendMouseButton(mapMouseButton(e.button), false, x, y);
  };

  const handleWheel = (e: React.WheelEvent<HTMLCanvasElement>) => {
    e.preventDefault();
    if (!permissions.allow_input) return;
    const dx = Math.sign(e.deltaX);
    const dy = Math.sign(e.deltaY) * 2;
    clientRef.current?.sendMouseScroll(dx, dy);
  };

  // Touch support for Android / tablets:
  // - "touch" mode: direct tap = left click at finger, drag = move
  // - "cursor" mode: moves the REAL Windows cursor on the host like a laptop trackpad
  // - Right click: configurable via `right_click_gesture` ("long_press" default, or "two_finger_tap")
  // - 2-finger pinch = zoom (1x..4x), 2-finger drag = pan when zoomed or scroll at 1x
  const touchStateRef = useRef<{
    startX: number;
    startY: number;
    lastX: number;
    lastY: number;
    smoothDx: number;
    smoothDy: number;
    moved: boolean;
    longPressTimer: number | null;
    pendingTapTimer: number | null;
    rightClicked: boolean;
    lastTapTime: number;
    pendingDrag: boolean;
    isDragging: boolean;
    twoFingerStartDist: number;
    twoFingerStartZoom: number;
    twoFingerMidX: number;
    twoFingerMidY: number;
    twoFingerMoved: boolean;
    wasTwoFinger: boolean;
  }>({
    startX: 0,
    startY: 0,
    lastX: 0,
    lastY: 0,
    smoothDx: 0,
    smoothDy: 0,
    moved: false,
    longPressTimer: null,
    pendingTapTimer: null,
    rightClicked: false,
    lastTapTime: 0,
    pendingDrag: false,
    isDragging: false,
    twoFingerStartDist: 0,
    twoFingerStartZoom: 1,
    twoFingerMidX: 0,
    twoFingerMidY: 0,
    twoFingerMoved: false,
    wasTwoFinger: false,
  });

  const getTouchNorm = (touch: React.Touch, el: HTMLCanvasElement | null) => {
    if (!el) return { x: 0.5, y: 0.5 };
    const rect = el.getBoundingClientRect();
    return {
      x: Math.max(0, Math.min(1, (touch.clientX - rect.left) / Math.max(1, rect.width))),
      y: Math.max(0, Math.min(1, (touch.clientY - rect.top) / Math.max(1, rect.height))),
    };
  };

  const isOverlayControlTarget = (target: EventTarget | null) => {
    if (!(target instanceof Element)) return false;
    return Boolean(target.closest("button, input, a, select, .clipboard-float-bar, .viewer-overlay-msg"));
  };

  const handleTouchStart = (e: React.TouchEvent<HTMLDivElement>) => {
    if (isOverlayControlTarget(e.target)) return;
    lastTouchTimeRef.current = performance.now();
    clientRef.current?.resumeAudio();
    if (isFullscreen && toolbarRevealed) {
      setToolbarRevealed(false);
      setShowSettings(false);
    }
    if (!permissions.allow_input || e.touches.length === 0) return;
    const ts = touchStateRef.current;
    if (ts.longPressTimer !== null) {
      window.clearTimeout(ts.longPressTimer);
      ts.longPressTimer = null;
    }

    if (e.touches.length === 2) {
      const t0 = e.touches[0];
      const t1 = e.touches[1];
      if (ts.pendingTapTimer !== null) {
        window.clearTimeout(ts.pendingTapTimer);
        ts.pendingTapTimer = null;
      }
      if (ts.isDragging) {
        const cur = virtualCursorRef.current;
        clientRef.current?.sendMouseButton("left", false, cur.x, cur.y);
        ts.isDragging = false;
        cursorElRef.current?.classList.remove("dragging");
      }
      ts.pendingDrag = false;
      ts.wasTwoFinger = true;
      ts.twoFingerMoved = false;
      ts.twoFingerStartDist = Math.hypot(t1.clientX - t0.clientX, t1.clientY - t0.clientY);
      ts.twoFingerStartZoom = zoomRef.current;
      ts.twoFingerMidX = (t0.clientX + t1.clientX) / 2;
      ts.twoFingerMidY = (t0.clientY + t1.clientY) / 2;
      ts.lastY = ts.twoFingerMidY;
      return;
    }

    const t = e.touches[0];
    ts.startX = t.clientX;
    ts.startY = t.clientY;
    ts.lastX = t.clientX;
    ts.lastY = t.clientY;
    ts.smoothDx = 0;
    ts.smoothDy = 0;
    ts.moved = false;
    ts.rightClicked = false;
    ts.wasTwoFinger = false;
    ts.isDragging = false;
    // Double-tap-and-drag (real trackpad behavior):
    // If a second touch arrives before pendingTapTimer fires, cancel Click #1 so dragging a
    // window title bar NEVER triggers a double-click (maximize)!
    if (touchMode === "cursor" && ts.pendingTapTimer !== null) {
      window.clearTimeout(ts.pendingTapTimer);
      ts.pendingTapTimer = null;
      ts.pendingDrag = true;
    } else {
      ts.pendingDrag = false;
    }

    const useLongPress = effectivePrefs.right_click_gesture !== "two_finger_tap";
    if (e.touches.length === 1) {
      if (touchMode === "touch") {
        const { x, y } = getTouchNorm(t, canvasRef.current);
        virtualCursorRef.current = { x, y };
        if (cursorElRef.current) {
          cursorElRef.current.style.left = `${x * 100}%`;
          cursorElRef.current.style.top = `${y * 100}%`;
        }
        clientRef.current?.sendMouseMove(x, y);
        if (useLongPress) {
          ts.longPressTimer = window.setTimeout(() => {
            if (!ts.moved) {
              ts.rightClicked = true;
              clientRef.current?.sendMouseButton("right", true, x, y);
              clientRef.current?.sendMouseButton("right", false, x, y);
            }
          }, 460);
        }
      } else if (useLongPress && !ts.pendingDrag) {
        ts.longPressTimer = window.setTimeout(() => {
          if (!ts.moved) {
            ts.rightClicked = true;
            const cur = virtualCursorRef.current;
            clientRef.current?.sendMouseButton("right", true, cur.x, cur.y);
            clientRef.current?.sendMouseButton("right", false, cur.x, cur.y);
          }
        }, 460);
      }
    }
  };

  const handleTouchMove = (e: React.TouchEvent<HTMLDivElement>) => {
    if (isOverlayControlTarget(e.target)) return;
    lastTouchTimeRef.current = performance.now();
    if (!permissions.allow_input || e.touches.length === 0) return;
    const ts = touchStateRef.current;

    if (e.touches.length === 2) {
      e.preventDefault();
      const t0 = e.touches[0];
      const t1 = e.touches[1];
      const dist = Math.hypot(t1.clientX - t0.clientX, t1.clientY - t0.clientY);
      const midX = (t0.clientX + t1.clientX) / 2;
      const midY = (t0.clientY + t1.clientY) / 2;

      if (!ts.wasTwoFinger || ts.twoFingerStartDist <= 8) {
        ts.wasTwoFinger = true;
        ts.twoFingerMoved = false;
        ts.twoFingerStartDist = dist;
        ts.twoFingerStartZoom = zoomRef.current;
        ts.twoFingerMidX = midX;
        ts.twoFingerMidY = midY;
        ts.lastY = midY;
        return;
      }

      const prevZoom = zoomRef.current;
      let nextZoom = prevZoom;
      if (Math.abs(dist - ts.twoFingerStartDist) > 2) {
        ts.twoFingerMoved = true;
        const ratio = dist / ts.twoFingerStartDist;
        nextZoom = Math.max(1.0, Math.min(4.0, ts.twoFingerStartZoom * ratio));
      }

      const moveDx = midX - ts.twoFingerMidX;
      const moveDy = midY - ts.twoFingerMidY;
      if (Math.hypot(moveDx, moveDy) > 1.5 || Math.abs(nextZoom - prevZoom) > 0.0001) {
        ts.twoFingerMoved = true;
        if (nextZoom > 1.01 || prevZoom > 1.01) {
          // Focal-point zoom + 2-finger pan directly on GPU compositor (0 React re-renders!)
          const stageRect = stageRef.current?.getBoundingClientRect();
          const cx = stageRect ? stageRect.left + stageRect.width / 2 : midX;
          const cy = stageRect ? stageRect.top + stageRect.height / 2 : midY;
          const scaleFactor = nextZoom / Math.max(1, prevZoom);
          const focalX = midX - cx;
          const focalY = midY - cy;
          const rawPanX = focalX - (focalX - panRef.current.x) * scaleFactor + moveDx;
          const rawPanY = focalY - (focalY - panRef.current.y) * scaleFactor + moveDy;
          const nextPan = clampPan(nextZoom, rawPanX, rawPanY);
          zoomRef.current = nextZoom;
          panRef.current = nextPan;
          applyTransformDom(nextZoom, nextPan.x, nextPan.y);
          ts.twoFingerMidX = midX;
          ts.twoFingerMidY = midY;
        } else if (Math.abs(ts.lastY - midY) > 12) {
          clientRef.current?.sendMouseScroll(0, Math.sign(ts.lastY - midY) * 2);
          ts.lastY = midY;
        }
      }
      return;
    }

    // Ignore leftover single finger right after a 2-finger pinch/pan until all fingers lift
    if (ts.wasTwoFinger) {
      return;
    }

    const t = e.touches[0];
    if (!ts.moved) {
      if (Math.hypot(t.clientX - ts.startX, t.clientY - ts.startY) <= 8) {
        return;
      }
      ts.moved = true;
      ts.lastX = t.clientX;
      ts.lastY = t.clientY;
      ts.smoothDx = 0;
      ts.smoothDy = 0;
      if (ts.longPressTimer !== null) {
        window.clearTimeout(ts.longPressTimer);
        ts.longPressTimer = null;
      }
      // Enter left-button drag mode (scrollbars, windows, files, text selection)
      if (touchMode === "cursor" && ts.pendingDrag) {
        ts.pendingDrag = false;
        ts.isDragging = true;
        const cur = virtualCursorRef.current;
        clientRef.current?.sendMouseButton("left", true, cur.x, cur.y);
        cursorElRef.current?.classList.add("dragging");
      }
    }

    if (touchMode === "cursor") {
      const rawDx = t.clientX - ts.lastX;
      const rawDy = t.clientY - ts.lastY;
      const rawSpeed = Math.hypot(rawDx, rawDy);
      if (rawSpeed < 0.15) {
        return; // tiny digitizer noise floor without sticky breakaway friction
      }
      ts.lastX = t.clientX;
      ts.lastY = t.clientY;

      // Zero-friction direct tracking (ultra-light 8% micro-jitter filter + smooth velocity curve)
      ts.smoothDx = ts.smoothDx * 0.08 + rawDx * 0.92;
      ts.smoothDy = ts.smoothDy * 0.08 + rawDy * 0.92;
      const smoothSpeed = Math.hypot(ts.smoothDx, ts.smoothDy);
      const gain =
        smoothSpeed <= 1.8
          ? 0.95
          : smoothSpeed >= 12
            ? 1.75
            : 0.95 + ((smoothSpeed - 1.8) / 10.2) * (1.75 - 0.95);

      const baseW =
        fitSizeRef.current?.width ||
        e.currentTarget.getBoundingClientRect().width / Math.max(1, zoomRef.current);
      const baseH =
        fitSizeRef.current?.height ||
        e.currentTarget.getBoundingClientRect().height / Math.max(1, zoomRef.current);
      const dx = (ts.smoothDx / Math.max(1, baseW)) * gain;
      const dy = (ts.smoothDy / Math.max(1, baseH)) * gain;

      const nx = Math.max(0, Math.min(1, virtualCursorRef.current.x + dx));
      const ny = Math.max(0, Math.min(1, virtualCursorRef.current.y + dy));
      virtualCursorRef.current = { x: nx, y: ny };

      // Update SVG cursor DOM directly (zero React re-renders during drag)
      if (cursorElRef.current) {
        cursorElRef.current.style.left = `${nx * 100}%`;
        cursorElRef.current.style.top = `${ny * 100}%`;
      }

      // Edge-push pan when zoomed (or when Android keyboard covers bottom): keep viewport still
      // while cursor moves inside visible area, and push smoothly once cursor reaches edges/keyboard.
      if (zoomRef.current > 1.02 || androidImeHeightRef.current > 0) {
        const z = zoomRef.current;
        const curPan = panRef.current;
        const stageW = stageRef.current?.clientWidth || baseW;
        const stageH = stageRef.current?.clientHeight || baseH;
        const imeH = androidImeHeightRef.current;
        const halfVisW = stageW / 2;
        const visH = Math.max(80, stageH - imeH);
        const marginX = Math.min(28, halfVisW * 0.12);
        const marginY = Math.min(24, (visH / 2) * 0.14);
        const limitX = Math.max(0, halfVisW - marginX);
        const visTop = -stageH / 2 + marginY;
        const visBottom = stageH / 2 - imeH - marginY;

        const cursorOffsetX = (nx - 0.5) * baseW * z + curPan.x;
        const cursorOffsetY = (ny - 0.5) * baseH * z + curPan.y;

        let rawPanX = curPan.x;
        let rawPanY = curPan.y;
        if (cursorOffsetX > limitX) {
          rawPanX -= cursorOffsetX - limitX;
        } else if (cursorOffsetX < -limitX) {
          rawPanX += -limitX - cursorOffsetX;
        }
        if (cursorOffsetY > visBottom) {
          rawPanY -= cursorOffsetY - visBottom;
        } else if (cursorOffsetY < visTop) {
          rawPanY += visTop - cursorOffsetY;
        }

        const nextPan = clampPan(z, rawPanX, rawPanY);
        if (Math.hypot(nextPan.x - curPan.x, nextPan.y - curPan.y) > 0.25) {
          panRef.current = nextPan;
          applyTransformDom(z, nextPan.x, nextPan.y);
        }
      }

      scheduleMouseMove(nx, ny);
      return;
    }

    const { x, y } = getTouchNorm(t, canvasRef.current);
    virtualCursorRef.current = { x, y };
    if (cursorElRef.current) {
      cursorElRef.current.style.left = `${x * 100}%`;
      cursorElRef.current.style.top = `${y * 100}%`;
    }
    scheduleMouseMove(x, y);
  };

  const handleTouchEnd = (e: React.TouchEvent<HTMLDivElement>) => {
    if (isOverlayControlTarget(e.target)) return;
    lastTouchTimeRef.current = performance.now();
    e.preventDefault();
    const ts = touchStateRef.current;
    if (ts.longPressTimer !== null) {
      window.clearTimeout(ts.longPressTimer);
      ts.longPressTimer = null;
    }
    if (!permissions.allow_input) return;

    // Two-finger quick tap -> right click when configured
    if (
      ts.wasTwoFinger &&
      e.touches.length === 0 &&
      !ts.twoFingerMoved &&
      effectivePrefs.right_click_gesture === "two_finger_tap"
    ) {
      ts.wasTwoFinger = false;
      const pos =
        touchMode === "cursor"
          ? virtualCursorRef.current
          : getTouchNorm(e.changedTouches[0], canvasRef.current);
      clientRef.current?.sendMouseButton("right", true, pos.x, pos.y);
      clientRef.current?.sendMouseButton("right", false, pos.x, pos.y);
      return;
    }

    if (ts.isDragging) {
      const cur = virtualCursorRef.current;
      clientRef.current?.sendMouseButton("left", false, cur.x, cur.y);
      ts.isDragging = false;
      ts.pendingDrag = false;
      ts.lastTapTime = 0;
      cursorElRef.current?.classList.remove("dragging");
      setVirtualCursor({ ...cur });
      setPan({ ...panRef.current });
      return;
    }

    if (ts.wasTwoFinger || ts.rightClicked || ts.moved) {
      ts.pendingDrag = false;
      if (ts.wasTwoFinger && e.touches.length === 0) {
        const finalZ =
          zoomRef.current <= 1.02
            ? 1.0
            : Math.min(4.0, Math.round(zoomRef.current * 100) / 100);
        const finalPan = clampPan(finalZ, panRef.current.x, panRef.current.y);
        zoomRef.current = finalZ;
        panRef.current = finalPan;
        ts.wasTwoFinger = false;
        ts.twoFingerMoved = false;
        ts.twoFingerStartDist = 0;
        applyTransformDom(finalZ, finalPan.x, finalPan.y);
        setZoom(finalZ);
        setPan(finalPan);
      }
      if (touchMode === "cursor" && ts.moved && !ts.wasTwoFinger) {
        const cur = virtualCursorRef.current;
        clientRef.current?.sendMouseMove(cur.x, cur.y);
        setVirtualCursor({ ...cur });
        setPan({ ...panRef.current });
      }
      return;
    }

    if (touchMode === "cursor") {
      const cur = { ...virtualCursorRef.current };
      if (ts.pendingDrag) {
        // User tapped twice quickly WITHOUT dragging -> true double-click!
        ts.pendingDrag = false;
        ts.lastTapTime = 0;
        clientRef.current?.sendMouseButton("left", true, cur.x, cur.y);
        clientRef.current?.sendMouseButton("left", false, cur.x, cur.y);
        clientRef.current?.sendMouseButton("left", true, cur.x, cur.y);
        clientRef.current?.sendMouseButton("left", false, cur.x, cur.y);
      } else {
        // Delay single click by 210ms so a quick 2nd touch + drag starts a clean 1-button drag
        if (ts.pendingTapTimer !== null) {
          window.clearTimeout(ts.pendingTapTimer);
        }
        ts.lastTapTime = performance.now();
        ts.pendingTapTimer = window.setTimeout(() => {
          ts.pendingTapTimer = null;
          clientRef.current?.sendMouseButton("left", true, cur.x, cur.y);
          clientRef.current?.sendMouseButton("left", false, cur.x, cur.y);
        }, 210);
      }
      return;
    }

    const t = e.changedTouches[0];
    if (!t) return;
    const { x, y } = getTouchNorm(t, canvasRef.current);
    virtualCursorRef.current = { x, y };
    if (cursorElRef.current) {
      cursorElRef.current.style.left = `${x * 100}%`;
      cursorElRef.current.style.top = `${y * 100}%`;
      cursorElRef.current.classList.add("clicking");
      window.setTimeout(() => cursorElRef.current?.classList.remove("clicking"), 150);
    }
    clientRef.current?.sendMouseButton("left", true, x, y);
    clientRef.current?.sendMouseButton("left", false, x, y);
  };

  const isEditableTarget = (target: EventTarget | null): boolean => {
    const el = target as HTMLElement | null;
    if (!el) return false;
    return (
      el.tagName === "INPUT" ||
      el.tagName === "TEXTAREA" ||
      el.tagName === "SELECT" ||
      el.isContentEditable
    );
  };

  useEffect(() => {
    // During focusout activeElement can still be the element losing focus.
    // Read it after the complete focus transition, including focusin.
    const update = () => queueMicrotask(() => setLocalEditableFocused(isEditableTarget(document.activeElement)));
    document.addEventListener("focusin", update);
    document.addEventListener("focusout", update);
    update();
    return () => {
      document.removeEventListener("focusin", update);
      document.removeEventListener("focusout", update);
    };
  }, []);

  // Track modifier keys currently pressed on the remote PC so losing window focus (e.g. pressing
  // Windows key or Alt+Tab) NEVER leaves Meta/Ctrl/Alt/Shift stuck down on the remote host!
  const remoteHeldModsRef = useRef<{
    ctrl: boolean;
    shift: boolean;
    alt: boolean;
    altGr: boolean;
    meta: boolean;
  }>({ ctrl: false, shift: false, alt: false, altGr: false, meta: false });

  const releaseAllRemoteModifiers = () => {
    hookMetaHeldRef.current = false;
    const client = clientRef.current;
    const held = remoteHeldModsRef.current;
    if (held.meta) {
      held.meta = false;
      client?.sendKeyEvent("MetaLeft", "Meta", false);
    }
    if (held.ctrl) {
      held.ctrl = false;
      client?.sendKeyEvent("ControlLeft", "Control", false);
    }
    if (held.alt) {
      held.alt = false;
      client?.sendKeyEvent("AltLeft", "Alt", false);
    }
    if (held.altGr) {
      held.altGr = false;
      client?.sendKeyEvent("AltRight", "AltGraph", false);
    }
    if (held.shift) {
      held.shift = false;
      client?.sendKeyEvent("ShiftLeft", "Shift", false);
    }
  };

  useEffect(() => {
    const onBlur = () => releaseAllRemoteModifiers();
    const onVis = () => {
      if (document.hidden) releaseAllRemoteModifiers();
    };
    window.addEventListener("blur", onBlur);
    document.addEventListener("visibilitychange", onVis);
    return () => {
      window.removeEventListener("blur", onBlur);
      document.removeEventListener("visibilitychange", onVis);
      releaseAllRemoteModifiers();
    };
  }, []);

  // Native Win32 low-level hook for Windows (Inicio) key:
  // When this viewer tab is active & connected, intercept Win key locally so ONLY the remote Start Menu opens!
  const canGrabSystemKeys =
    isActive &&
    status === "connected" &&
    permissions.allow_input &&
    !showFiles &&
    !showBackstage &&
    !chatOpen &&
    !showSettings &&
    !localEditableFocused &&
    stageFocused &&
    isDesktopTauri;

  useEffect(() => {
    if (!isDesktopTauri || !canGrabSystemKeys) return;
    let unlisten: (() => void) | undefined;
    let disposed = false;
    void onViewerSystemKey(({ code, key, pressed, alt, ctrl, shift }) => {
      if (isEditableTarget(document.activeElement)) return;
      const isMeta = code === "MetaLeft" || code === "MetaRight";
      const isCtrl = code === "ControlLeft" || code === "ControlRight";
      const isShift = code === "ShiftLeft" || code === "ShiftRight";
      const isAltLeft = code === "AltLeft";
      const isAltRight = code === "AltRight";
      if (isMeta) {
        hookMetaHeldRef.current = pressed;
        remoteHeldModsRef.current.meta = pressed;
      } else if (isCtrl) remoteHeldModsRef.current.ctrl = pressed;
      else if (isShift) remoteHeldModsRef.current.shift = pressed;
      else if (isAltLeft) remoteHeldModsRef.current.alt = pressed;
      else if (isAltRight) remoteHeldModsRef.current.altGr = pressed;
      // Hook events and browser modifier events travel through separate queues.
      // Reassert the modifiers before system shortcuts to preserve their order.
      const shortcut = !isMeta && !isCtrl && !isShift && !isAltLeft && !isAltRight;
      if (shortcut && pressed) {
        if (ctrl) {
          clientRef.current?.sendKeyEvent("ControlLeft", "Control", true);
          remoteHeldModsRef.current.ctrl = true;
        }
        if (alt) {
          clientRef.current?.sendKeyEvent("AltLeft", "Alt", true);
          remoteHeldModsRef.current.alt = true;
        }
        if (shift) {
          clientRef.current?.sendKeyEvent("ShiftLeft", "Shift", true);
          remoteHeldModsRef.current.shift = true;
        }
      }
      clientRef.current?.sendKeyEvent(code, key, pressed);
      if (shortcut && !pressed) {
        if (!ctrl && remoteHeldModsRef.current.ctrl) {
          clientRef.current?.sendKeyEvent("ControlLeft", "Control", false);
          remoteHeldModsRef.current.ctrl = false;
        }
        if (!alt && remoteHeldModsRef.current.alt) {
          clientRef.current?.sendKeyEvent("AltLeft", "Alt", false);
          remoteHeldModsRef.current.alt = false;
        }
        if (!shift && remoteHeldModsRef.current.shift) {
          clientRef.current?.sendKeyEvent("ShiftLeft", "Shift", false);
          remoteHeldModsRef.current.shift = false;
        }
      }
    }).then((fn) => {
      if (disposed) fn();
      else {
        unlisten = fn;
        void setViewerKeyboardGrab(true).then((ok) => {
          if (!ok && !disposed) {
            flashToast("No se pudo activar la captura de teclas del sistema");
          }
        });
      }
    }).catch((error) => {
      console.warn("No se pudo escuchar el teclado remoto:", error);
      if (!disposed) flashToast("No se pudo activar la captura de teclas del sistema");
    });
    return () => {
      disposed = true;
      void setViewerKeyboardGrab(false);
      unlisten?.();
      releaseAllRemoteModifiers();
    };
  }, [canGrabSystemKeys, isDesktopTauri]);

  // In desktop fullscreen, use the Keyboard Lock API so Windows key & Alt+Tab go directly
  // to the remote PC instead of opening the local Start Menu!
  useEffect(() => {
    if (isTouchDevice) return;
    const kbd = (
      navigator as unknown as {
        keyboard?: {
          lock?: (keys?: string[]) => Promise<void>;
          unlock?: () => void;
        };
      }
    ).keyboard;
    if (!kbd) return;
    const canLock = isDesktopTauri ? canGrabSystemKeys :
      isActive && status === "connected" && permissions.allow_input &&
      !showFiles && !showBackstage && !chatOpen && stageFocused;
    if (isFullscreen && canLock) {
      kbd.lock?.(["MetaLeft", "MetaRight", "AltLeft", "AltRight", "Tab"]).catch(() => { });
    } else {
      kbd.unlock?.();
    }
    return () => {
      kbd.unlock?.();
    };
  }, [isFullscreen, isTouchDevice, isDesktopTauri, canGrabSystemKeys, isActive, status, permissions.allow_input, showFiles, showBackstage, chatOpen, stageFocused]);

  const handleKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (showFiles || status !== "connected" || isEditableTarget(e.target)) return;
    clientRef.current?.resumeAudio();

    if ((e.ctrlKey || e.metaKey) && e.code === "KeyV" && !e.shiftKey) {
      // On Tauri desktop, intercept Ctrl+V BEFORE WebView2 opens the Windows clipboard,
      // implementing true bidirectional "last-copied wins" for files, images, and text!
      if (isDesktopTauri && permissions.allow_clipboard) {
        e.preventDefault();
        pasteHandledAtRef.current = performance.now();
        void (async () => {
          const curSeq = await getLocalClipboardSeq();
          // If the local clipboard has NOT changed since the remote PC last synced its clipboard
          // to us, DO NOT overwrite the remote clipboard — just forward Ctrl+V so the remote PC
          // pastes whatever was copied most recently on the remote PC!
          if (curSeq > 0 && curSeq === lastSyncedLocalSeqRef.current) {
            if (permissionsRef.current.allow_input) {
              clientRef.current?.sendKeyEvent("ControlLeft", "Control", true);
              clientRef.current?.sendKeyEvent("KeyV", "v", true);
              clientRef.current?.sendKeyEvent("KeyV", "v", false);
              clientRef.current?.sendKeyEvent("ControlLeft", "Control", false);
            }
            return;
          }
          if (curSeq > 0) {
            lastSyncedLocalSeqRef.current = curSeq;
          }

          if (permissionsRef.current.allow_file_transfer) {
            const localPaths = await getLocalClipboardPaths();
            if (localPaths.length > 0) {
              try {
                flashToast("Preparando archivos/carpetas para pegar...");
                const batch = await expandLocalPaths(localPaths);
                if (batch.entries.length > 0) {
                  const label =
                    batch.roots.length === 1
                      ? batch.roots[0]
                      : `${batch.roots.length} elementos`;
                  flashToast(`Enviando ${label} (${formatBytes(batch.total_bytes)})...`);
                  await clientRef.current?.streamLocalEntriesToHost({
                    entries: batch.entries,
                    totalBytes: batch.total_bytes,
                    mode: "clipboard_paste",
                    clipboardRoot: batch.roots.length === 1 ? batch.roots[0] : null,
                    clipboardRoots: batch.roots,
                    pasteAfterReceive: true,
                    label,
                  });
                  return;
                }
              } catch (err) {
                flashToast(`Error leyendo carpeta/archivo local: ${String(err)}`);
                return;
              }
            }

            // Native Win32 bitmap read (Win+Shift+S, PrintScreen, Copy Image) -> lands as CF_BITMAP on remote PC!
            const bmpB64 = await readLocalClipboardBitmap();
            if (bmpB64) {
              try {
                const bytes = base64ToBytes(bmpB64);
                const ab = bytes.buffer.slice(
                  bytes.byteOffset,
                  bytes.byteOffset + bytes.byteLength
                ) as ArrayBuffer;
                const file = new File([ab], "remoteconnect-clip-img.bmp", {
                  type: "image/bmp",
                });
                flashToast(`Pegando imagen en la PC remota (${formatBytes(file.size)})...`);
                await clientRef.current?.pasteFileToHost(file, true);
                return;
              } catch {
                // fall through to Web Clipboard API / text
              }
            }
          }

          // Web Clipboard API image fallback (macOS/Linux or non-BMP clipboard)
          if (permissionsRef.current.allow_file_transfer && navigator.clipboard?.read) {
            try {
              const items = await navigator.clipboard.read();
              for (const item of items) {
                const imgType = item.types.find((t) => t.startsWith("image/"));
                if (imgType) {
                  const blob = await item.getType(imgType);
                  if (blob.size > 0) {
                    const ext = imgType.includes("jpeg") || imgType.includes("jpg")
                      ? "jpg"
                      : imgType.includes("webp")
                        ? "webp"
                        : imgType.includes("gif")
                          ? "gif"
                          : "png";
                    const file = new File([blob], `clipboard-image-${Date.now()}.${ext}`, {
                      type: imgType,
                    });
                    flashToast(`Pegando imagen en la PC remota (${formatBytes(file.size)})...`);
                    await clientRef.current?.pasteFileToHost(file, true);
                    return;
                  }
                }
              }
            } catch {
              // Clipboard image read not available or denied -> fall through to text
            }
          }

          // No files/folders/image on local clipboard -> sync text if present, then forward Ctrl+V
          const clipText = await readLocalClipboardText();
          if (clipText) {
            clientRef.current?.sendClipboard(clipText);
          }
          if (permissionsRef.current.allow_input) {
            clientRef.current?.sendKeyEvent("ControlLeft", "Control", true);
            clientRef.current?.sendKeyEvent("KeyV", "v", true);
            clientRef.current?.sendKeyEvent("KeyV", "v", false);
            clientRef.current?.sendKeyEvent("ControlLeft", "Control", false);
          }
        })();
        return;
      }
      return;
    }

    if (!isDesktopTauri && (e.ctrlKey || e.metaKey) && e.shiftKey && e.code === "KeyV") {
      if (remoteCopiedFiles.length > 0 && permissions.allow_file_transfer) {
        e.preventDefault();
        remoteCopiedFiles.forEach((f) =>
          clientRef.current?.requestFileDownload(f.path)
        );
        flashToast(`Descargando ${remoteCopiedFiles.length} archivo(s) del anfitrión...`);
        return;
      }
    }

    if (!permissions.allow_input) return;
    e.preventDefault();

    // Self-healing modifier reconciliation: if a previous keyup was missed (e.g. OS stole focus on
    // Windows key), release any stale remote modifier BEFORE forwarding this key!
    const held = remoteHeldModsRef.current;
    const isMetaKey = e.code === "MetaLeft" || e.code === "MetaRight" || e.key === "Meta";
    const isCtrlKey = e.code === "ControlLeft" || e.code === "ControlRight";
    const isAltLeft = e.code === "AltLeft";
    const isAltRight = e.code === "AltRight";
    const isShiftKey = e.code === "ShiftLeft" || e.code === "ShiftRight";

    if (held.meta && !e.metaKey && !isMetaKey && !hookMetaHeldRef.current) {
      held.meta = false;
      clientRef.current?.sendKeyEvent("MetaLeft", "Meta", false);
    }
    if (held.ctrl && !e.ctrlKey && !isCtrlKey) {
      held.ctrl = false;
      clientRef.current?.sendKeyEvent("ControlLeft", "Control", false);
    }
    if (held.alt && !e.altKey && !isAltLeft) {
      held.alt = false;
      clientRef.current?.sendKeyEvent("AltLeft", "Alt", false);
    }
    if (held.altGr && !e.altKey && !isAltRight) {
      held.altGr = false;
      clientRef.current?.sendKeyEvent("AltRight", "AltGraph", false);
    }
    if (held.shift && !e.shiftKey && !isShiftKey) {
      held.shift = false;
      clientRef.current?.sendKeyEvent("ShiftLeft", "Shift", false);
    }

    if (isMetaKey) held.meta = true;
    else if (isCtrlKey) held.ctrl = true;
    else if (isAltLeft) held.alt = true;
    else if (isAltRight) held.altGr = true;
    else if (isShiftKey) held.shift = true;

    // Never forward Dead/IME composition keys (e.g. Spanish accent key ´ ` ^ ¨ ~) as raw OEM
    // virtual keys — otherwise the remote PC types a stray `'` or `[` before the composed character!
    if (e.key === "Dead" || e.key === "Process") {
      if (e.code) {
        unicodeKeysRef.current.add(e.code);
      }
      return;
    }

    // For printable punctuation, shifted symbols (? ! : ; ( ) " / _ @ # etc.) and accented/non-ASCII
    // characters typed without Ctrl/Meta/Alt shortcuts, inject via Unicode (`code = ""`) so
    // `Shift + ...` and `AltGr + ...` ALWAYS produce the exact character typed on Windows/macOS/Linux
    // regardless of the remote PC's keyboard layout!
    const isAltGr = e.getModifierState("AltGraph") || (e.ctrlKey && e.altKey);
    const hasShortcutMod = (e.ctrlKey && !isAltGr) || (e.altKey && !isAltGr) || e.metaKey || hookMetaHeldRef.current;
    const isDoubleDead =
      e.key === "´´" || e.key === "``" || e.key === "^^" || e.key === "¨¨" || e.key === "~~";
    if (
      !hasShortcutMod &&
      (isDoubleDead || (e.key.length === 1 && !/^[a-zA-Z0-9 ]$/.test(e.key)))
    ) {
      if (e.code) {
        unicodeKeysRef.current.add(e.code);
      }
      clientRef.current?.sendKeyEvent("", e.key, true);
      return;
    }

    clientRef.current?.sendKeyEvent(e.code, e.key, true);
  };

  const handleKeyUp = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (showFiles || status !== "connected" || !permissions.allow_input || isEditableTarget(e.target)) return;
    if ((e.ctrlKey || e.metaKey) && e.code === "KeyV" && !e.shiftKey) {
      return;
    }
    e.preventDefault();
    if (e.code && unicodeKeysRef.current.has(e.code)) {
      unicodeKeysRef.current.delete(e.code);
      return;
    }
    const held = remoteHeldModsRef.current;
    if (e.code === "MetaLeft" || e.code === "MetaRight" || e.key === "Meta") held.meta = false;
    else if (e.code === "ControlLeft" || e.code === "ControlRight") held.ctrl = false;
    else if (e.code === "AltLeft") held.alt = false;
    else if (e.code === "AltRight") held.altGr = false;
    else if (e.code === "ShiftLeft" || e.code === "ShiftRight") held.shift = false;
    clientRef.current?.sendKeyEvent(e.code, e.key, false);
  };

  // Sticky modifier keys + special Windows keys helper for Android / touch devices
  const MOD_MAP: Record<
    keyof typeof stickyMods,
    { code: string; key: string }
  > = {
    ctrl: { code: "ControlLeft", key: "Control" },
    shift: { code: "ShiftLeft", key: "Shift" },
    win: { code: "MetaLeft", key: "Meta" },
    alt: { code: "AltLeft", key: "Alt" },
    altGr: { code: "AltRight", key: "AltGraph" },
  };

  const toggleStickyMod = (mod: keyof typeof stickyMods) => {
    if (!permissions.allow_input) return;
    setStickyMods((prev) => {
      const nextVal = !prev[mod];
      const def = MOD_MAP[mod];
      clientRef.current?.sendKeyEvent(def.code, def.key, nextVal);
      return { ...prev, [mod]: nextVal };
    });
  };

  const releaseAllStickyMods = () => {
    setStickyMods((prev) => {
      let changed = false;
      const next = { ...prev };
      (Object.keys(MOD_MAP) as Array<keyof typeof stickyMods>).forEach((m) => {
        if (prev[m]) {
          changed = true;
          next[m] = false;
          const def = MOD_MAP[m];
          clientRef.current?.sendKeyEvent(def.code, def.key, false);
        }
      });
      return changed ? next : prev;
    });
  };

  const tapSpecialKey = (code: string, key: string) => {
    if (!permissions.allow_input) return;
    clientRef.current?.resumeAudio();
    clientRef.current?.sendKeyEvent(code, key, true);
    clientRef.current?.sendKeyEvent(code, key, false);
    releaseAllStickyMods();
  };

  const tapCombo = (
    mods: Array<{ code: string; key: string }>,
    code: string,
    key: string
  ) => {
    if (!permissions.allow_input) return;
    clientRef.current?.resumeAudio();
    for (const m of mods) {
      clientRef.current?.sendKeyEvent(m.code, m.key, true);
    }
    clientRef.current?.sendKeyEvent(code, key, true);
    clientRef.current?.sendKeyEvent(code, key, false);
    for (let i = mods.length - 1; i >= 0; i--) {
      clientRef.current?.sendKeyEvent(mods[i].code, mods[i].key, false);
    }
    releaseAllStickyMods();
  };

  const syncMobileTextBuffer = (el: HTMLDivElement) => {
    if (window.scrollY !== 0 || window.scrollX !== 0) {
      window.scrollTo(0, 0);
    }
    // If Gboard inserted an <img> directly into contentEditable, convert & paste it to the remote PC
    const embeddedImg = el.querySelector("img");
    if (embeddedImg && embeddedImg.src && permissions.allow_file_transfer && permissions.allow_clipboard) {
      const src = embeddedImg.src;
      el.innerHTML = "";
      lastSentMobileTextRef.current = "";
      void fetch(src)
        .then((r) => r.blob())
        .then(async (blob) => {
          const ext = blob.type.includes("jpeg")
            ? "jpg"
            : blob.type.includes("webp")
              ? "webp"
              : blob.type.includes("gif")
                ? "gif"
                : "png";
          const file = new File([blob], `clipboard-image-${Date.now()}.${ext}`, {
            type: blob.type || "image/png",
          });
          flashToast("Pegando imagen en la PC remota...");
          await clientRef.current?.pasteFileToHost(file, true);
        })
        .catch(() => { });
      return;
    }

    const nextStr = (el.textContent || "").replace(/\u00a0/g, " ");
    if (!permissions.allow_input) {
      el.textContent = "";
      lastSentMobileTextRef.current = "";
      return;
    }

    const prevChars = Array.from(lastSentMobileTextRef.current);
    const nextChars = Array.from(nextStr);

    let prefix = 0;
    const minLen = Math.min(prevChars.length, nextChars.length);
    while (prefix < minLen && prevChars[prefix] === nextChars[prefix]) {
      prefix++;
    }

    const deleteCount = prevChars.length - prefix;
    const addedChars = nextChars.slice(prefix);

    // Erase ONLY the suffix replaced by Android autocorrect / swipe / backspace
    for (let i = 0; i < deleteCount; i++) {
      tapSpecialKey("Backspace", "Backspace");
    }

    const hasMod =
      stickyMods.ctrl || stickyMods.alt || stickyMods.win || stickyMods.altGr;
    for (const ch of addedChars) {
      if (hasMod && /^[a-zA-Z]$/.test(ch)) {
        const upper = ch.toUpperCase();
        clientRef.current?.sendKeyEvent(`Key${upper}`, ch.toLowerCase(), true);
        clientRef.current?.sendKeyEvent(`Key${upper}`, ch.toLowerCase(), false);
      } else if (hasMod && /^[0-9]$/.test(ch)) {
        clientRef.current?.sendKeyEvent(`Digit${ch}`, ch, true);
        clientRef.current?.sendKeyEvent(`Digit${ch}`, ch, false);
      } else {
        clientRef.current?.sendKeyEvent("", ch, true);
        clientRef.current?.sendKeyEvent("", ch, false);
      }
    }

    if (addedChars.length > 0 && hasMod) {
      releaseAllStickyMods();
    }

    lastSentMobileTextRef.current = nextStr;

    // Keep the current sentence in the hidden IME buffer so Android Gboard does NOT treat
    // every space as a brand-new empty field (which caused every word to auto-capitalize!).
    // Only reset on modifier shortcuts or very long lines; Enter & blur also reset cleanly.
    if (!mobileComposingRef.current && (hasMod || nextChars.length >= 200)) {
      el.textContent = "";
      lastSentMobileTextRef.current = "";
    }
  };

  const handleMobileTextInput = (e: React.FormEvent<HTMLDivElement>) => {
    syncMobileTextBuffer(e.currentTarget);
  };

  const handleMobileInputKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (!permissions.allow_input) return;
    if (e.key === "Backspace") {
      const currentText = (e.currentTarget.textContent || "").replace(/\u00a0/g, " ");
      if (currentText.length === 0 && lastSentMobileTextRef.current.length === 0) {
        e.preventDefault();
        tapSpecialKey("Backspace", "Backspace");
      }
      // If buffer is non-empty, let onInput compute the exact Backspace diff (prevents double-delete)
      return;
    }
    if (e.key === "Enter" || e.key === "Tab") {
      e.preventDefault();
      e.currentTarget.textContent = "";
      lastSentMobileTextRef.current = "";
      mobileComposingRef.current = false;
      tapSpecialKey(e.key, e.key);
    }
  };

  const handleMobilePaste = async (e: React.ClipboardEvent<HTMLDivElement>) => {
    e.stopPropagation();
    const collected: File[] = [];
    if (e.clipboardData?.files && e.clipboardData.files.length > 0) {
      collected.push(...Array.from(e.clipboardData.files));
    } else if (e.clipboardData?.items) {
      for (const item of Array.from(e.clipboardData.items)) {
        if (item.kind === "file") {
          const f = item.getAsFile();
          if (f) collected.push(f);
        }
      }
    }

    if (collected.length > 0 && permissions.allow_file_transfer && permissions.allow_clipboard) {
      e.preventDefault();
      if (mobileInputRef.current) mobileInputRef.current.innerHTML = "";
      for (const rawFile of collected) {
        const ext = rawFile.type.includes("jpeg")
          ? "jpg"
          : rawFile.type.includes("webp")
            ? "webp"
            : rawFile.type.includes("gif")
              ? "gif"
              : "png";
        const file =
          rawFile.name && rawFile.name.includes(".")
            ? rawFile
            : new File([rawFile], `clipboard-image-${Date.now()}.${ext}`, {
              type: rawFile.type || "image/png",
            });
        flashToast(`Pegando imagen en la PC remota (${file.name})...`);
        await clientRef.current?.pasteFileToHost(file, true);
      }
      return;
    }

    const text = e.clipboardData?.getData("text/plain");
    if (text) {
      e.preventDefault();
      if (mobileInputRef.current) mobileInputRef.current.innerHTML = "";
      if (permissions.allow_clipboard) {
        clientRef.current?.sendClipboard(text);
      }
      if (permissions.allow_input) {
        clientRef.current?.sendKeyEvent("ControlLeft", "Control", true);
        clientRef.current?.sendKeyEvent("KeyV", "v", true);
        clientRef.current?.sendKeyEvent("KeyV", "v", false);
        clientRef.current?.sendKeyEvent("ControlLeft", "Control", false);
      }
    }
  };

  // Native Tauri OS drag-and-drop listener (supports full folders and multi-GB files with zero RAM bloat)
  useEffect(() => {
    if (!isTauriEnv()) return;
    let unlisten: (() => void) | null = null;
    let cancelled = false;
    void getCurrentWindow()
      .onDragDropEvent(async (event) => {
        if (event.payload.type !== "drop") return;
        if (statusRef.current !== "connected") return;
        const paths = event.payload.paths || [];
        if (paths.length === 0) return;
        if (!permissionsRef.current.allow_file_transfer) {
          flashToast("El anfitrión no habilitó la transferencia de archivos");
          return;
        }
        try {
          flashToast("Analizando archivos y carpetas a enviar...");
          const batch = await expandLocalPaths(paths);
          if (batch.entries.length === 0) return;
          const label =
            batch.roots.length === 1 ? batch.roots[0] : `${batch.roots.length} elementos`;
          if (showFilesRef.current && currentPathRef.current) {
            setFileStatus(`Subiendo ${label} (${formatBytes(batch.total_bytes)})...`);
            await clientRef.current?.streamLocalEntriesToHost({
              entries: batch.entries,
              totalBytes: batch.total_bytes,
              mode: "upload_dir",
              targetDir: currentPathRef.current,
              label,
            });
            clientRef.current?.requestFileList(currentPathRef.current);
          } else {
            flashToast(`Enviando ${label} (${formatBytes(batch.total_bytes)})...`);
            await clientRef.current?.streamLocalEntriesToHost({
              entries: batch.entries,
              totalBytes: batch.total_bytes,
              mode: "clipboard_paste",
              clipboardRoot: batch.roots.length === 1 ? batch.roots[0] : null,
              clipboardRoots: batch.roots,
              pasteAfterReceive: false,
              label,
            });
            flashToast(`Enviado al anfitrión: ${label}`);
          }
        } catch (err) {
          flashToast(`Error al transferir: ${String(err)}`);
        }
      })
      .then((fn) => {
        if (cancelled) fn();
        else unlisten = fn;
      })
      .catch(() => { });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  const handlePaste = async (e: React.ClipboardEvent<HTMLDivElement>) => {
    if (showFiles || status !== "connected" || isEditableTarget(e.target)) return;
    pasteHandledAtRef.current = performance.now();
    const domFiles = Array.from(e.clipboardData.files || []);
    const plainText = e.clipboardData.getData("text/plain");

    if (permissions.allow_file_transfer && permissions.allow_clipboard && isTauriEnv()) {
      // Prevent default synchronously before awaiting OS clipboard inspection
      if (domFiles.length > 0 || !plainText) {
        e.preventDefault();
      }
      const localPaths = await getLocalClipboardPaths();
      if (localPaths.length > 0) {
        e.preventDefault();
        try {
          flashToast("Preparando archivos/carpetas para pegar...");
          const batch = await expandLocalPaths(localPaths);
          if (batch.entries.length > 0) {
            const label =
              batch.roots.length === 1 ? batch.roots[0] : `${batch.roots.length} elementos`;
            flashToast(`Enviando ${label} (${formatBytes(batch.total_bytes)})...`);
            await clientRef.current?.streamLocalEntriesToHost({
              entries: batch.entries,
              totalBytes: batch.total_bytes,
              mode: "clipboard_paste",
              clipboardRoot: batch.roots.length === 1 ? batch.roots[0] : null,
              clipboardRoots: batch.roots,
              pasteAfterReceive: true,
              label,
            });
            return;
          }
        } catch (err) {
          flashToast(`Error leyendo carpeta/archivo local: ${String(err)}`);
          return;
        }
      }
    }

    if (domFiles.length > 0 && permissions.allow_file_transfer && permissions.allow_clipboard) {
      e.preventDefault();
      for (const file of domFiles) {
        flashToast(`Enviando archivo con Ctrl+V: ${file.name}...`);
        await clientRef.current?.pasteFileToHost(file, true);
      }
      return;
    }

    if (plainText && permissions.allow_clipboard) {
      e.preventDefault();
      clientRef.current?.sendClipboard(plainText);
    }
    if (permissions.allow_input) {
      clientRef.current?.sendKeyEvent("ControlLeft", "Control", true);
      clientRef.current?.sendKeyEvent("KeyV", "v", true);
      clientRef.current?.sendKeyEvent("KeyV", "v", false);
      clientRef.current?.sendKeyEvent("ControlLeft", "Control", false);
    }
  };

  const handleDrop = async (e: React.DragEvent<HTMLDivElement>) => {
    e.preventDefault();
    // In Tauri desktop, native onDragDropEvent handles OS file & folder drops directly from disk.
    if (isTauriEnv()) return;
    if (!permissions.allow_file_transfer) {
      flashToast("El anfitrión no habilitó la transferencia de archivos");
      return;
    }

    // Browser fallback: recursively traverse dropped directories via webkitGetAsEntry
    type WebkitEntry = {
      isFile: boolean;
      isDirectory: boolean;
      name: string;
      file?: (cb: (f: File) => void, err?: (e: unknown) => void) => void;
      createReader?: () => { readEntries: (cb: (entries: WebkitEntry[]) => void) => void };
    };
    const collected: { file: File; relPath: string }[] = [];
    const walkEntry = async (entry: WebkitEntry, prefix: string): Promise<void> => {
      const rel = prefix ? `${prefix}/${entry.name}` : entry.name;
      if (entry.isFile && entry.file) {
        const f = await new Promise<File | null>((res) =>
          entry.file!((file) => res(file), () => res(null))
        );
        if (f) collected.push({ file: f, relPath: rel });
      } else if (entry.isDirectory && entry.createReader) {
        const reader = entry.createReader();
        while (true) {
          const batch = await new Promise<WebkitEntry[]>((res) =>
            reader.readEntries((list) => res(list))
          );
          if (batch.length === 0) break;
          for (const child of batch) {
            await walkEntry(child, rel);
          }
        }
      }
    };

    const items = Array.from(e.dataTransfer.items || []);
    let topRoot: string | null = null;
    const entries: WebkitEntry[] = items
      .map((it) => it.webkitGetAsEntry?.() as unknown as WebkitEntry | null)
      .filter((en): en is WebkitEntry => Boolean(en));

    if (entries.length > 0) {
      if (entries.length === 1 && entries[0].isDirectory) {
        topRoot = entries[0].name;
      }
      for (const en of entries) {
        await walkEntry(en, "");
      }
    } else {
      for (const f of Array.from(e.dataTransfer.files || [])) {
        collected.push({ file: f, relPath: f.name });
      }
    }

    if (collected.length > 0) {
      const label = topRoot || (collected.length === 1 ? collected[0].relPath : `${collected.length} archivos`);
      flashToast(`Enviando al anfitrión: ${label}...`);
      await clientRef.current?.pasteBrowserFilesToHost(collected, topRoot, false, label);
    }
  };

  const sendLocalClipboard = async () => {
    if (!permissions.allow_clipboard) return;
    try {
      if (isTauriEnv() && permissions.allow_file_transfer) {
        const bmpB64 = await readLocalClipboardBitmap();
        if (bmpB64) {
          const bytes = base64ToBytes(bmpB64);
          const ab = bytes.buffer.slice(
            bytes.byteOffset,
            bytes.byteOffset + bytes.byteLength
          ) as ArrayBuffer;
          const file = new File([ab], "remoteconnect-clip-img.bmp", { type: "image/bmp" });
          flashToast("Enviando imagen del portapapeles al equipo remoto...");
          await clientRef.current?.pasteFileToHost(file, false);
          return;
        }
      }
      const text = isTauriEnv()
        ? (await readLocalClipboardText()) || ""
        : await navigator.clipboard.readText();
      if (text) {
        clientRef.current?.sendClipboard(text);
        flashToast("Texto del portapapeles enviado al equipo remoto");
      } else {
        flashToast("No hay texto ni imagen en tu portapapeles local");
      }
    } catch {
      // ignore
    }
  };

  const toggleMute = () => {
    const next = !audioMuted;
    setAudioMuted(next);
    clientRef.current?.setAudioMuted(next);
    if (!next) clientRef.current?.resumeAudio();
  };

  const toggleFullscreen = async () => {
    const next = !isFullscreen;
    if (hideToolbarTimerRef.current !== null) {
      window.clearTimeout(hideToolbarTimerRef.current);
      hideToolbarTimerRef.current = null;
    }
    setShowSettings(false);
    setToolbarRevealed(false);
    if (isTauriEnv()) {
      try {
        await getCurrentWindow().setFullscreen(next);
        setIsFullscreen(next);
      } catch {
        // fallback to DOM fullscreen
        if (next) {
          await document.documentElement.requestFullscreen().catch(() => { });
        } else {
          await document.exitFullscreen().catch(() => { });
        }
        setIsFullscreen(next);
      }
    } else {
      if (next) {
        await document.documentElement.requestFullscreen().catch(() => { });
      } else {
        await document.exitFullscreen().catch(() => { });
      }
    }
    stageRef.current?.focus();
  };

  const revealToolbar = () => {
    if (hideToolbarTimerRef.current !== null) {
      window.clearTimeout(hideToolbarTimerRef.current);
      hideToolbarTimerRef.current = null;
    }
    setToolbarRevealed(true);
  };

  const scheduleHideToolbar = () => {
    if (hideToolbarTimerRef.current !== null) {
      window.clearTimeout(hideToolbarTimerRef.current);
    }
    hideToolbarTimerRef.current = window.setTimeout(() => {
      setToolbarRevealed(false);
      setShowSettings(false);
    }, 450);
  };

  const openAndroidKeyboard = () => {
    const el = mobileInputRef.current;
    if (!el) return;
    setShowSpecialKeys(false);
    el.contentEditable = "true";
    el.setAttribute("inputmode", "text");
    el.tabIndex = 0;
    el.focus({ preventScroll: true });
  };

  const closeAndroidKeyboard = () => {
    const el = mobileInputRef.current;
    if (!el) return;
    el.textContent = "";
    lastSentMobileTextRef.current = "";
    mobileComposingRef.current = false;
    el.contentEditable = "false";
    el.setAttribute("inputmode", "none");
    el.tabIndex = -1;
    el.blur();
  };

  const isImmersive = isFullscreen || phoneWindowMode;
  const isAndroidMenuHidden = isTouchDevice && (isImmersive ? !toolbarRevealed : androidMenuMinimized);

  return (
    <div
      className={`viewer-shell ${isImmersive ? "fullscreen" : ""} ${isImmersive && toolbarRevealed ? "toolbar-revealed" : ""
        } ${!isImmersive && androidMenuMinimized ? "toolbar-minimized" : ""}`}
    >
      {isImmersive && !toolbarRevealed && !isTouchDevice && (
        <div
          className="fullscreen-hover-zone"
          onMouseEnter={() => {
            revealToolbar();
          }}
        >
          <button
            type="button"
            className="fullscreen-handle-pill"
            onClick={revealToolbar}
          >
            <ChevronDown size={12} />
            Menú
          </button>
          {voiceCallActive && (
            <>
              <button
                type="button"
                className={`fullscreen-handle-pill ${voiceMicMuted ? "" : "active"}`}
                onClick={(e) => {
                  e.stopPropagation();
                  toggleViewerVoiceMic();
                }}
              >
                {voiceMicMuted ? <MicOff size={11} /> : <Mic size={11} />}
                {formatRecTime(voiceCallSeconds)}
              </button>
              <button
                type="button"
                className="fullscreen-handle-pill active"
                style={{ borderColor: "var(--danger)", color: "#fca5a5" }}
                onClick={(e) => {
                  e.stopPropagation();
                  endViewerVoiceCall(true);
                }}
              >
                <PhoneOff size={11} />
                Colgar
              </button>
            </>
          )}
          {isRecording && (
            <button
              type="button"
              className="fullscreen-handle-pill active"
              style={{ borderColor: "var(--danger)", color: "#fca5a5" }}
              onClick={(e) => {
                e.stopPropagation();
                toggleRecording();
              }}
            >
              <Square size={10} fill="currentColor" />
              {formatRecTime(recordSeconds)}
            </button>
          )}
        </div>
      )}

      {isAndroidMenuHidden && (
        <div className={`android-fab-hub ${fabOpen ? "open" : ""}`}>
          <div className="android-fab-cascade" aria-hidden={!fabOpen}>
            <button
              type="button"
              className="android-fab-item"
              style={{ transitionDelay: fabOpen ? "0ms" : "90ms" }}
              onClick={(e) => {
                e.stopPropagation();
                setFabOpen(false);
                setAndroidMenuMinimized(false);
                if (isImmersive) revealToolbar();
              }}
            >
              <span className="android-fab-label">Menú</span>
              <span className="android-fab-dot">
                <Sliders size={15} />
              </span>
            </button>

            <button
              type="button"
              className={`android-fab-item ${showSpecialKeys ? "active" : ""}`}
              style={{ transitionDelay: fabOpen ? "30ms" : "65ms" }}
              onClick={(e) => {
                e.stopPropagation();
                setShowSpecialKeys((v) => {
                  const next = !v;
                  if (next) {
                    setAndroidImeOpen(false);
                    closeAndroidKeyboard();
                  }
                  return next;
                });
                setFabOpen(false);
              }}
            >
              <span className="android-fab-label">Teclas</span>
              <span className="android-fab-dot">
                <Keyboard size={15} />
              </span>
            </button>

            <button
              type="button"
              className="android-fab-item"
              style={{ transitionDelay: fabOpen ? "60ms" : "45ms" }}
              onClick={(e) => {
                e.stopPropagation();
                setFabOpen(false);
                openAndroidKeyboard();
              }}
            >
              <span className="android-fab-label">Teclado</span>
              <span className="android-fab-dot">⌨</span>
            </button>

            {getAndroidClipboard() && (
              <button
                type="button"
                className="android-fab-item"
                style={{ transitionDelay: fabOpen ? "90ms" : "30ms" }}
                onClick={(e) => {
                  e.stopPropagation();
                  setFabOpen(false);
                  getAndroidClipboard()?.openGboardImagePaste();
                }}
              >
                <span className="android-fab-label">Imagen</span>
                <span className="android-fab-dot">
                  <ImageIcon size={15} />
                </span>
              </button>
            )}

            {voiceCallActive ? (
              <>
                <button
                  type="button"
                  className={`android-fab-item ${voiceMicMuted ? "" : "active"}`}
                  style={{ transitionDelay: fabOpen ? "115ms" : "15ms" }}
                  onClick={(e) => {
                    e.stopPropagation();
                    toggleViewerVoiceMic();
                  }}
                >
                  <span className="android-fab-label">
                    {voiceMicMuted ? "Activar mic" : formatRecTime(voiceCallSeconds)}
                  </span>
                  <span className="android-fab-dot">
                    {voiceMicMuted ? <MicOff size={15} /> : <Mic size={15} />}
                  </span>
                </button>
                <button
                  type="button"
                  className="android-fab-item danger"
                  style={{ transitionDelay: fabOpen ? "140ms" : "0ms" }}
                  onClick={(e) => {
                    e.stopPropagation();
                    setFabOpen(false);
                    endViewerVoiceCall(true);
                  }}
                >
                  <span className="android-fab-label">Colgar</span>
                  <span className="android-fab-dot">
                    <PhoneOff size={15} />
                  </span>
                </button>
              </>
            ) : (
              <button
                type="button"
                className="android-fab-item"
                style={{ transitionDelay: fabOpen ? "115ms" : "15ms" }}
                onClick={(e) => {
                  e.stopPropagation();
                  setFabOpen(false);
                  void beginViewerVoiceCall(true);
                }}
              >
                <span className="android-fab-label">Llamada Voz</span>
                <span className="android-fab-dot">
                  <Phone size={15} />
                </span>
              </button>
            )}

            <button
              type="button"
              className={`android-fab-item ${isRecording ? "danger" : ""}`}
              style={{ transitionDelay: fabOpen ? "160ms" : "0ms" }}
              onClick={(e) => {
                e.stopPropagation();
                setFabOpen(false);
                toggleRecording();
              }}
            >
              <span className="android-fab-label">
                {isRecording ? `Detener ${formatRecTime(recordSeconds)}` : "Grabar"}
              </span>
              <span className="android-fab-dot">
                {isRecording ? (
                  <Square size={13} fill="currentColor" />
                ) : (
                  <Circle size={13} fill="#ef4444" color="#ef4444" />
                )}
              </span>
            </button>
          </div>

          <button
            type="button"
            className={`android-fab-trigger ${fabOpen ? "open" : ""} ${voiceCallActive || isRecording ? "live" : ""
              }`}
            onClick={(e) => {
              e.stopPropagation();
              setFabOpen((v) => !v);
            }}
            aria-label="Abrir menú flotante"
          >
            {fabOpen ? <X size={19} /> : <Zap size={19} />}
          </button>
        </div>
      )}

      <div
        className={`viewer-toolbar ${isImmersive && toolbarRevealed ? "revealed" : ""}`}
        onMouseEnter={() => {
          if (isImmersive) revealToolbar();
        }}
        onMouseLeave={() => {
          if (isImmersive) scheduleHideToolbar();
        }}
      >
        <div className="viewer-toolbar-group">
          <Monitor size={18} color="var(--accent)" />
          <strong style={{ fontSize: 14 }}>{hostName}</strong>
          <span className="viewer-badge">
            <Zap size={11} />
            {transportMode === "p2p"
              ? isLanP2p
                ? "P2P LAN"
                : "P2P Directo"
              : transportMode === "relay" ? "TURN Relay" : transportMode === "unknown" ? "Ruta no verificada" : "Conectando P2P..."}
          </span>
          {!permissions.allow_input && (
            <span
              className="viewer-badge"
              style={{ background: "var(--warning-soft)", color: "var(--warning-text)" }}
            >
              Solo lectura
            </span>
          )}
          <span className="viewer-metrics">
            <span className="viewer-metric-fps">{liveFps} FPS</span>
            <span className="viewer-metric-kbps">{liveKbps} kbps</span>
            {rttMs !== null && (
              <span className="viewer-metric-rtt">
                <Activity size={11} />
                {rttMs} ms
              </span>
            )}
          </span>
        </div>

        <div className="viewer-toolbar-group">
          {displays.length > 1 && (
            <select
              value={selectedDisplay}
              onChange={(e) =>
                applyStreamConfig(fps, bitrateKbps, Number(e.target.value), scale)
              }
              style={{ padding: "5px 9px", fontSize: 12 }}
              title="Cambiar monitor remoto"
            >
              {displays.map((d, idx) => (
                <option key={d.id} value={idx}>
                  Pantalla {idx + 1}
                  {d.is_primary ? " ★" : ""} ({d.width}×{d.height})
                </option>
              ))}
            </select>
          )}

          {isTouchDevice && (
            <>
              <button
                className="btn btn-secondary btn-sm"
                onClick={() => {
                  const next = touchMode === "touch" ? "cursor" : "touch";
                  setTouchMode(next);
                  // Show the REAL Windows system cursor (arrow, hand, I-beam, resize, loading)
                  applyStreamConfig(fps, bitrateKbps, selectedDisplay, scale, next === "cursor");
                  if (next === "cursor") {
                    clientRef.current?.sendMouseMove(
                      virtualCursorRef.current.x,
                      virtualCursorRef.current.y
                    );
                  }
                  flashToast(
                    next === "cursor"
                      ? "Modo Cursor: arrastra para mover, toca para clic"
                      : "Modo Táctil directo: toca directamente donde quieras hacer clic"
                  );
                }}
                title="Cambiar entre modo Táctil directo y Cursor real de Windows"
              >
                {touchMode === "cursor" ? (
                  <>
                    <MousePointer2 size={14} color="var(--accent)" />
                    Cursor
                  </>
                ) : (
                  <>
                    <Hand size={14} color="var(--accent)" />
                    Táctil
                  </>
                )}
              </button>
              <div style={{ display: "inline-flex", alignItems: "center", gap: 2 }}>
                <button
                  className="btn btn-secondary btn-sm"
                  style={{ padding: "5px 8px" }}
                  onClick={() => updateZoom(zoom - 0.5)}
                  title="Alejar zoom"
                >
                  −
                </button>
                <button
                  className="btn btn-secondary btn-sm"
                  style={{ padding: "5px 7px", fontFamily: "JetBrains Mono, monospace", fontSize: 11 }}
                  onClick={() => updateZoom(1.0)}
                  title="Restablecer zoom a 100%"
                >
                  {Math.round(zoom * 100)}%
                </button>
                <button
                  className="btn btn-secondary btn-sm"
                  style={{ padding: "5px 8px" }}
                  onClick={() => updateZoom(zoom + 0.5)}
                  title="Acercar zoom"
                >
                  +
                </button>
              </div>
              {permissions.allow_input && (
                <button
                  className="btn btn-secondary btn-sm"
                  onClick={openAndroidKeyboard}
                  title="Abrir teclado virtual"
                >
                  <Keyboard size={14} />
                  Teclado
                </button>
              )}
              <button
                className={`btn btn-sm ${showSpecialKeys ? "btn-primary" : "btn-secondary"}`}
                onClick={() => {
                  setShowSpecialKeys((s) => {
                    const next = !s;
                    if (next) {
                      setAndroidImeOpen(false);
                      closeAndroidKeyboard();
                    }
                    return next;
                  });
                }}
                title="Mostrar / ocultar barra de teclas especiales Windows"
              >
                <Sliders size={14} />
                Teclas
              </button>
            </>
          )}

          {permissions.allow_audio && (
            <button
              className="btn btn-secondary btn-sm"
              onClick={toggleMute}
              title={audioMuted ? "Activar audio remoto" : "Silenciar audio remoto"}
            >
              {audioMuted ? (
                <VolumeX size={14} />
              ) : (
                <Volume2 size={14} color="var(--success)" />
              )}
              {audioMuted ? "Silenciado" : "Audio"}
            </button>
          )}

          {voiceCallActive ? (
            <div style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
              <button
                className={`btn btn-sm ${voiceMicMuted ? "btn-secondary" : "btn-primary"}`}
                onClick={toggleViewerVoiceMic}
                title={voiceMicMuted ? "Activar micrófono" : "Silenciar micrófono"}
              >
                {voiceMicMuted ? <MicOff size={14} /> : <Mic size={14} />}
                {formatRecTime(voiceCallSeconds)}
              </button>
              <button
                className="btn btn-danger btn-sm"
                onClick={() => endViewerVoiceCall(true)}
                title="Colgar llamada de voz"
              >
                <PhoneOff size={14} />
                Colgar
              </button>
            </div>
          ) : (
            <button
              className="btn btn-secondary btn-sm"
              onClick={() => void beginViewerVoiceCall(true)}
              title="Iniciar llamada de voz P2P nativa (silencia audio remoto para evitar eco)"
            >
              <Phone size={14} color="var(--success)" />
              Voz
            </button>
          )}

          <button
            className={`btn btn-sm ${chatOpen ? "btn-primary" : "btn-secondary"}`}
            onClick={() => setChatOpen((v) => !v)}
            title="Chat rápido"
            style={{ position: "relative" }}
          >
            <MessageSquare size={14} />
            Chat
            {unreadChat > 0 && (
              <span className="viewer-chat-badge">{unreadChat}</span>
            )}
          </button>

          <button
            className={`btn btn-sm ${isRecording ? "btn-danger" : "btn-secondary"}`}
            onClick={toggleRecording}
            title="Grabar sesión localmente en esta PC (nunca se guarda en el servidor)"
          >
            {isRecording ? (
              <>
                <Square size={12} fill="currentColor" />
                REC {formatRecTime(recordSeconds)}
              </>
            ) : (
              <>
                <Circle size={12} color="#ef4444" fill="#ef4444" />
                Grabar
              </>
            )}
          </button>

          <button
            className="btn btn-secondary btn-sm"
            onClick={() => setShowSettings((s) => !s)}
            title="Calidad, Bitrate H.264 y FPS"
          >
            <Sliders size={14} />
            Calidad
          </button>

          {permissions.allow_clipboard && (
            <button
              className="btn btn-secondary btn-sm"
              onClick={sendLocalClipboard}
              title="Enviar portapapeles local al equipo remoto"
            >
              <Clipboard size={14} />
              Portapapeles
            </button>
          )}

          {permissions.allow_file_transfer && (
            <button
              className="btn btn-secondary btn-sm"
              onClick={() => {
                setShowFiles(true);
                clientRef.current?.requestFileList(currentPath || undefined);
              }}
            >
              <FolderOpen size={14} />
              Archivos
            </button>
          )}

          {!isPortraitRemote && permissions.allow_input && (
            <>
              <button
                className={`btn btn-sm ${showBackstage ? "btn-primary" : "btn-secondary"}`}
                onClick={() => {
                  setShowBackstage(true);
                  setShowRebootMenu(false);
                }}
                title="Modo Backstage: Consola PowerShell/CMD, CPU/RAM/Discos, Procesos y Servicios en segundo plano"
              >
                <Terminal size={14} />
                Backstage
              </button>

              <button
                className="btn btn-secondary btn-sm"
                onClick={() => {
                  clientRef.current?.sendSas();
                  flashToast("Enviando Ctrl+Alt+Supr (SAS)...");
                }}
                title="Enviar Ctrl+Alt+Supr nativo de Windows (pantalla de bloqueo / UAC)"
              >
                <ShieldAlert size={14} />
                Ctrl+Alt+Supr
              </button>

              <button
                className={`btn btn-sm ${privacyEnabled ? "btn-primary" : "btn-secondary"}`}
                onClick={() => {
                  clientRef.current?.setPrivacyScreen(!privacyEnabled);
                }}
                title={
                  privacyEnabled
                    ? "Desactivar pantalla de privacidad y devolver monitor/teclado al anfitrión"
                    : "Pantalla de privacidad: oscurece el monitor físico remoto y bloquea mouse/teclado local"
                }
              >
                {privacyEnabled ? <EyeOff size={14} /> : <Eye size={14} />}
                Privacidad
              </button>

              <div className="reboot-menu-wrap">
                <button
                  className={`btn btn-sm ${showRebootMenu ? "btn-primary" : "btn-secondary"}`}
                  onClick={() => setShowRebootMenu((v) => !v)}
                  title="Reiniciar equipo remoto y reconectar automáticamente"
                >
                  <Power size={14} />
                  Reiniciar
                </button>
                {showRebootMenu && (
                  <div className="reboot-dropdown">
                    <button
                      type="button"
                      className="reboot-dropdown-item"
                      onClick={() => {
                        setShowRebootMenu(false);
                        rebootReconnectingRef.current = true;
                        clientRef.current?.sendRemoteReboot(false);
                        flashToast("Reiniciando equipo remoto... reconectará automáticamente.");
                      }}
                    >
                      <Power size={13} />
                      <span>Reinicio normal + reconectar</span>
                    </button>
                    <button
                      type="button"
                      className="reboot-dropdown-item"
                      onClick={() => {
                        setShowRebootMenu(false);
                        rebootReconnectingRef.current = true;
                        clientRef.current?.sendRemoteReboot(true);
                        flashToast("Reiniciando en Modo Seguro con red... reconectará automáticamente.");
                      }}
                    >
                      <ShieldAlert size={13} />
                      <span>Modo Seguro (con red) + reconectar</span>
                    </button>
                  </div>
                )}
              </div>
            </>
          )}

          <button
            className="icon-btn"
            onClick={onToggleTheme}
            title={theme === "dark" ? "Cambiar a tema claro" : "Cambiar a tema oscuro"}
          >
            {theme === "dark" ? <Sun size={16} /> : <Moon size={16} />}
          </button>

          {isPortraitRemote && !isTouchDevice && isTauriEnv() && (
            <button
              className={`btn btn-sm ${phoneWindowMode ? "btn-primary" : "btn-secondary"}`}
              onClick={() => {
                const next = !phoneWindowMode;
                setIsPhoneWindowMode(next);
                if (next) {
                  setToolbarRevealed(false);
                  setShowSettings(false);
                }
                const aspect = remoteDims.w / Math.max(1, remoteDims.h);
                void setPhoneWindowMode(next, aspect);
              }}
              title={
                phoneWindowMode
                  ? "Restaurar tamaño normal de ventana"
                  : "Ajustar la ventana al tamaño exacto del celular"
              }
            >
              <Smartphone size={14} />
              {phoneWindowMode ? "Ventana normal" : "Modo Celular"}
            </button>
          )}

          <button
            className="icon-btn"
            onClick={toggleFullscreen}
            title={
              isFullscreen
                ? "Salir de pantalla completa"
                : "Pantalla completa (sin barra superior)"
            }
          >
            {isFullscreen ? <Minimize2 size={16} /> : <Maximize size={16} />}
          </button>

          <button
            className="btn btn-danger btn-sm"
            onClick={() => {
              clientRef.current?.disconnect();
              onExit(`Desconectado de ${hostName}`);
            }}
          >
            <X size={14} />
            Desconectar
          </button>

          {((isImmersive && toolbarRevealed) || (isTouchDevice && !isImmersive && !androidMenuMinimized)) && (
            <button
              className="btn btn-secondary btn-sm"
              onClick={() => {
                if (isImmersive) {
                  setToolbarRevealed(false);
                } else {
                  setAndroidMenuMinimized(true);
                }
                setShowSettings(false);
              }}
              title="Minimizar barra de menú"
            >
              <ChevronUp size={14} />
              Ocultar
            </button>
          )}
        </div>

        {showSettings && (!isImmersive || toolbarRevealed) && !androidMenuMinimized && (
          <div className="viewer-settings-bar">
            <div className="viewer-settings-presets">
              <button
                className="btn btn-secondary btn-sm"
                onClick={() => {
                  userAdjustedQualityRef.current = true;
                  applyStreamConfig(60, 4000, selectedDisplay, 0.75);
                }}
              >
                60 FPS
              </button>
              <button
                className="btn btn-secondary btn-sm"
                onClick={() => {
                  userAdjustedQualityRef.current = true;
                  applyStreamConfig(30, 4000, selectedDisplay, 1.0);
                }}
              >
                30 FPS
              </button>
              <button
                className="btn btn-secondary btn-sm"
                onClick={() => {
                  userAdjustedQualityRef.current = true;
                  applyStreamConfig(30, 8000, selectedDisplay, 1.0);
                }}
              >
                Alta (8 Mbps)
              </button>
              <button
                className="btn btn-primary btn-sm"
                onClick={() => {
                  userAdjustedQualityRef.current = true;
                  applyStreamConfig(60, 16000, selectedDisplay, 1.0);
                }}
              >
                Ultra LAN (16 Mbps)
              </button>
            </div>
            <label className="viewer-settings-slider">
              <span>FPS ({fps})</span>
              <input
                type="range"
                min={10}
                max={60}
                step={5}
                value={fps}
                onChange={(e) => {
                  userAdjustedQualityRef.current = true;
                  applyStreamConfig(Number(e.target.value), bitrateKbps, selectedDisplay, scale);
                }}
              />
            </label>
            <label className="viewer-settings-slider">
              <span>Bitrate ({(bitrateKbps / 1000).toFixed(1)} Mbps)</span>
              <input
                type="range"
                min={500}
                max={20000}
                step={500}
                value={bitrateKbps}
                onChange={(e) => {
                  userAdjustedQualityRef.current = true;
                  applyStreamConfig(fps, Number(e.target.value), selectedDisplay, scale);
                }}
              />
            </label>
            <label className="viewer-settings-slider">
              <span>Escala ({Math.round(scale * 100)}%)</span>
              <input
                type="range"
                min={50}
                max={100}
                step={5}
                value={Math.round(scale * 100)}
                onChange={(e) =>
                  applyStreamConfig(
                    fps,
                    bitrateKbps,
                    selectedDisplay,
                    Number(e.target.value) / 100
                  )
                }
              />
            </label>
          </div>
        )}
      </div>

      <div
        ref={stageRef}
        className="viewer-stage"
        tabIndex={0}
        onFocus={(e) => { if (e.target === e.currentTarget) setStageFocused(true); }}
        onBlur={(e) => {
          if (e.target === e.currentTarget) {
            setStageFocused(false);
            hookMetaHeldRef.current = false;
            releaseAllRemoteModifiers();
          }
        }}
        onKeyDown={handleKeyDown}
        onKeyUp={handleKeyUp}
        onPaste={handlePaste}
        onDragOver={(e) => e.preventDefault()}
        onDrop={handleDrop}
        onTouchStart={handleTouchStart}
        onTouchMove={handleTouchMove}
        onTouchEnd={handleTouchEnd}
        onTouchCancel={() => {
          const ts = touchStateRef.current;
          if (ts.longPressTimer !== null) {
            window.clearTimeout(ts.longPressTimer);
            ts.longPressTimer = null;
          }
          if (ts.pendingTapTimer !== null) {
            window.clearTimeout(ts.pendingTapTimer);
            ts.pendingTapTimer = null;
          }
          if (ts.isDragging) {
            const cur = virtualCursorRef.current;
            clientRef.current?.sendMouseButton("left", false, cur.x, cur.y);
            ts.isDragging = false;
            cursorElRef.current?.classList.remove("dragging");
          }
          ts.pendingDrag = false;
          ts.wasTwoFinger = false;
          ts.twoFingerMoved = false;
          ts.twoFingerStartDist = 0;
          const finalZ =
            zoomRef.current <= 1.02
              ? 1.0
              : Math.min(4.0, Math.round(zoomRef.current * 100) / 100);
          const finalPan = clampPan(finalZ, panRef.current.x, panRef.current.y);
          zoomRef.current = finalZ;
          panRef.current = finalPan;
          applyTransformDom(finalZ, finalPan.x, finalPan.y);
          setZoom(finalZ);
          setPan(finalPan);
        }}
        onContextMenu={(e) => e.preventDefault()}
      >
        <div
          ref={canvasWrapRef}
          className="viewer-canvas-wrap"
          style={{
            transform: `translate3d(${panRef.current.x.toFixed(2)}px, ${panRef.current.y.toFixed(2)}px, 0) scale(${zoomRef.current.toFixed(4)})`,
            transformOrigin: "center center",
          }}
        >
          <div
            className={`viewer-canvas-box${isPortraitRemote ? " phone-frame" : ""}`}
            style={
              fitSize
                ? { width: `${fitSize.width}px`, height: `${fitSize.height}px` }
                : undefined
            }
          >
            <canvas
              ref={canvasRef}
              className="viewer-canvas"
              style={{ touchAction: "none" }}
              onMouseEnter={refreshCanvasRect}
              onPointerMove={handlePointerMove}
              onMouseDown={handleMouseDown}
              onMouseUp={handleMouseUp}
              onWheel={handleWheel}
              onContextMenu={(e) => e.preventDefault()}
            />
            {isTouchDevice && status === "connected" && permissions.allow_input && (() => {
              const activeShape: Exclude<CursorShape, "hidden"> = isPortraitRemote
                ? "default"
                : remoteCursorShape;
              const isArrowHotspot =
                activeShape === "default" ||
                activeShape === "progress" ||
                activeShape === "help";
              const hotspotClass = isArrowHotspot
                ? "hotspot-arrow"
                : activeShape === "pointer"
                  ? "hotspot-pointer"
                  : "hotspot-center";
              return (
                <svg
                  ref={cursorElRef}
                  className={`remote-preview-cursor ${hotspotClass}${
                    remoteCursorHidden && !isPortraitRemote ? " is-remote-hidden" : ""
                  }`}
                  data-shape={activeShape}
                  viewBox="0 0 24 24"
                  width="22"
                  height="22"
                  aria-hidden="true"
                  style={{
                    left: `${virtualCursorRef.current.x * 100}%`,
                    top: `${virtualCursorRef.current.y * 100}%`,
                  }}
                >
                  {activeShape === "text" && (
                    <g strokeLinecap="round" strokeLinejoin="round">
                      <path
                        d="M8.5 3.5 H15.5 M12 3.5 V20.5 M8.5 20.5 H15.5"
                        fill="none"
                        stroke="#ffffff"
                        strokeWidth="4.2"
                      />
                      <path
                        d="M8.5 3.5 H15.5 M12 3.5 V20.5 M8.5 20.5 H15.5"
                        fill="none"
                        stroke="#0f172a"
                        strokeWidth="1.9"
                      />
                    </g>
                  )}
                  {activeShape === "pointer" && (
                    <path
                      d="M9 2.2 C9.9 2.2 10.6 2.9 10.6 3.8 V10.2 C11.1 9.8 11.7 9.6 12.3 9.7 C12.9 9.8 13.4 10.2 13.7 10.7 C14.2 10.2 14.9 10.1 15.6 10.3 C16.3 10.5 16.8 11.1 17 11.8 C17.5 11.4 18.2 11.3 18.8 11.6 C19.5 11.9 19.9 12.6 19.9 13.4 V16.4 C19.9 19.5 17.5 21.8 14.4 21.8 H11.8 C9.8 21.8 8.3 20.8 7.3 19.1 L4.4 14.3 C3.9 13.5 4.2 12.5 5 12 C5.7 11.6 6.6 11.8 7.1 12.5 L7.4 12.9 V3.8 C7.4 2.9 8.1 2.2 9 2.2 Z"
                      fill="#ffffff"
                      stroke="#0f172a"
                      strokeWidth="1.6"
                      strokeLinejoin="round"
                    />
                  )}
                  {activeShape === "crosshair" && (
                    <g strokeLinecap="round">
                      <path
                        d="M12 2.5 V21.5 M2.5 12 H21.5"
                        fill="none"
                        stroke="#ffffff"
                        strokeWidth="4.0"
                      />
                      <path
                        d="M12 2.5 V21.5 M2.5 12 H21.5"
                        fill="none"
                        stroke="#0f172a"
                        strokeWidth="1.8"
                      />
                    </g>
                  )}
                  {activeShape === "move" && (
                    <path
                      d="M12 2 L15 5.4 H13.1 V10.9 H18.6 V9 L22 12 L18.6 15 V13.1 H13.1 V18.6 H15 L12 22 L9 18.6 H10.9 V13.1 H5.4 V15 L2 12 L5.4 9 V10.9 H10.9 V5.4 H9 Z"
                      fill="#ffffff"
                      stroke="#0f172a"
                      strokeWidth="1.4"
                      strokeLinejoin="round"
                    />
                  )}
                  {activeShape === "ew-resize" && (
                    <path
                      d="M2 12 L7.2 7.2 V10.5 H16.8 V7.2 L22 12 L16.8 16.8 V13.5 H7.2 V16.8 Z"
                      fill="#ffffff"
                      stroke="#0f172a"
                      strokeWidth="1.5"
                      strokeLinejoin="round"
                    />
                  )}
                  {activeShape === "ns-resize" && (
                    <path
                      d="M12 2 L16.8 7.2 H13.5 V16.8 H16.8 L12 22 L7.2 16.8 H10.5 V7.2 H7.2 Z"
                      fill="#ffffff"
                      stroke="#0f172a"
                      strokeWidth="1.5"
                      strokeLinejoin="round"
                    />
                  )}
                  {activeShape === "nwse-resize" && (
                    <path
                      d="M4.2 4.2 L11.5 4.2 L9.1 6.6 L17.4 14.9 L19.8 12.5 L19.8 19.8 L12.5 19.8 L14.9 17.4 L6.6 9.1 L4.2 11.5 Z"
                      fill="#ffffff"
                      stroke="#0f172a"
                      strokeWidth="1.5"
                      strokeLinejoin="round"
                    />
                  )}
                  {activeShape === "nesw-resize" && (
                    <path
                      d="M19.8 4.2 L19.8 11.5 L17.4 9.1 L9.1 17.4 L11.5 19.8 L4.2 19.8 L4.2 12.5 L6.6 14.9 L14.9 6.6 L12.5 4.2 Z"
                      fill="#ffffff"
                      stroke="#0f172a"
                      strokeWidth="1.5"
                      strokeLinejoin="round"
                    />
                  )}
                  {activeShape === "wait" && (
                    <g>
                      <path
                        d="M6.5 3.5 H17.5 V6.2 L13.6 12 L17.5 17.8 V20.5 H6.5 V17.8 L10.4 12 L6.5 6.2 Z"
                        fill="#ffffff"
                        stroke="#0f172a"
                        strokeWidth="1.6"
                        strokeLinejoin="round"
                      />
                      <path d="M8.8 18 H15.2 L12 13.5 Z" fill="#0f172a" />
                    </g>
                  )}
                  {activeShape === "not-allowed" && (
                    <g>
                      <circle cx="12" cy="12" r="8.8" fill="#ffffff" stroke="#dc2626" strokeWidth="2.4" />
                      <line x1="6.2" y1="6.2" x2="17.8" y2="17.8" stroke="#dc2626" strokeWidth="2.4" strokeLinecap="round" />
                    </g>
                  )}
                  {activeShape === "progress" && (
                    <g>
                      <path
                        d="M3 2 L3 17.5 L7.6 13.4 L10.6 19.5 L12.9 18.3 L10 12.3 L15.8 12.3 Z"
                        fill="#ffffff"
                        stroke="#0f172a"
                        strokeWidth="1.6"
                        strokeLinejoin="round"
                      />
                      <circle cx="17.8" cy="6.8" r="4.1" fill="#ffffff" stroke="#0f172a" strokeWidth="1.2" />
                      <path d="M17.8 2.7 A4.1 4.1 0 0 1 21.9 6.8" fill="none" stroke="#2563eb" strokeWidth="2.1" strokeLinecap="round" />
                    </g>
                  )}
                  {activeShape === "help" && (
                    <g>
                      <path
                        d="M3 2 L3 17.5 L7.6 13.4 L10.6 19.5 L12.9 18.3 L10 12.3 L15.8 12.3 Z"
                        fill="#ffffff"
                        stroke="#0f172a"
                        strokeWidth="1.6"
                        strokeLinejoin="round"
                      />
                      <circle cx="18.2" cy="6.4" r="4.5" fill="#ffffff" stroke="#0f172a" strokeWidth="1.3" />
                      <text
                        x="18.2"
                        y="9.1"
                        textAnchor="middle"
                        fontSize="7.8"
                        fontWeight="800"
                        fill="#0f172a"
                        fontFamily="sans-serif"
                      >
                        ?
                      </text>
                    </g>
                  )}
                  {activeShape === "default" && (
                    <path
                      d="M3 2 L3 19 L8.2 14.4 L11.5 21.2 L14.1 19.9 L10.8 13.1 L17.5 13.1 Z"
                      fill="#ffffff"
                      stroke="#0f172a"
                      strokeWidth="1.8"
                      strokeLinejoin="round"
                    />
                  )}
                </svg>
              );
            })()}
          </div>
        </div>

        {!isDesktopTauri && remoteCopiedFiles.length > 0 && permissions.allow_file_transfer && (
          <div className="clipboard-float-bar">
            <span>
              Copiado en el equipo remoto:{" "}
              <strong>
                {remoteCopiedFiles.length === 1
                  ? `${remoteCopiedFiles[0].name} (${remoteCopiedFiles[0].is_dir
                    ? "Carpeta"
                    : formatBytes(remoteCopiedFiles[0].size)
                  })`
                  : `${remoteCopiedFiles.length} elementos`}
              </strong>
            </span>
            <button
              className="btn btn-primary btn-sm"
              onClick={() => {
                remoteCopiedFiles.forEach((f) =>
                  clientRef.current?.requestFileDownload(f.path)
                );
                setRemoteCopiedFiles([]);
              }}
            >
              <Download size={13} />
              Descargar aquí (Ctrl+Shift+V)
            </button>
            <button
              className="icon-btn"
              onClick={() => setRemoteCopiedFiles([])}
              title="Cerrar"
            >
              <X size={14} />
            </button>
          </div>
        )}

        {transferProgress && !showFiles && (
          <div
            className="clipboard-float-bar"
            style={{
              flexDirection: "column",
              alignItems: "stretch",
              minWidth: 280,
              maxWidth: 440,
              gap: 6,
            }}
          >
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, fontSize: 12.5 }}>
              <strong style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                {transferProgress.direction === "upload" ? "Enviando" : "Descargando"}: {transferProgress.label}
              </strong>
              <button
                className="icon-btn"
                onClick={() => clientRef.current?.cancelActiveTransfer()}
                title="Cancelar transferencia"
              >
                <X size={14} />
              </button>
            </div>
            <div style={{ height: 6, borderRadius: 999, background: "rgba(255,255,255,0.16)", overflow: "hidden" }}>
              <div
                style={{
                  width: `${transferProgress.totalBytes > 0
                      ? Math.min(100, Math.round((transferProgress.transferredBytes / transferProgress.totalBytes) * 100))
                      : 0
                    }%`,
                  height: "100%",
                  background: "var(--accent)",
                  transition: "width 120ms linear",
                }}
              />
            </div>
            <div style={{ display: "flex", justifyContent: "space-between", gap: 8, fontSize: 11.5, opacity: 0.85 }}>
              <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                {transferProgress.fileIndex}/{transferProgress.totalFiles} · {transferProgress.currentFile}
              </span>
              <span style={{ flexShrink: 0, fontVariantNumeric: "tabular-nums" }}>
                {formatBytes(transferProgress.transferredBytes)} / {formatBytes(transferProgress.totalBytes)}
                {transferProgress.speedBps > 0 ? ` · ${formatBytes(transferProgress.speedBps)}/s` : ""}
              </span>
            </div>
          </div>
        )}

        {status !== "connected" && (
          <div className="viewer-overlay-msg">
            <div style={{ fontSize: 17, fontWeight: 700, color: "#f8fafc" }}>
              {status === "connecting" && "Conectando al servidor Rust..."}
              {status === "waiting_approval" && "Esperando aprobación del equipo remoto..."}
              {status === "disconnected" && "Desconectado"}
            </div>
            <div>{statusDetail}</div>
            {(status === "disconnected" || status === "waiting_approval") && (
              <form
                onSubmit={(e) => {
                  e.preventDefault();
                  const cleanPin = retryPin.trim();
                  if (status === "waiting_approval" && !cleanPin) return;
                  activePinRef.current = cleanPin || undefined;
                  rememberPinRef.current = rememberRetryPin;
                  if (rememberRetryPin && cleanPin) {
                    onRememberPin?.(targetDeviceId, cleanPin);
                  }
                  clientRef.current?.disconnect();
                  setStatus("connecting");
                  setStatusDetail(
                    cleanPin
                      ? "Conectando con contraseña/PIN..."
                      : "Reintentando conexión..."
                  );
                  void clientRef.current?.connect({
                    serverUrl,
                    targetDeviceId,
                    viewerName,
                    pin: cleanPin || undefined,
                    authToken,
                    turnUrls: effectivePrefs.turn_urls,
                    turnUsername: effectivePrefs.turn_username,
                    turnCredential: effectivePrefs.turn_credential,
                    forceTurnRelay: effectivePrefs.force_turn_relay,
                  });
                }}
                style={{
                  display: "flex",
                  flexDirection: "column",
                  gap: 10,
                  width: "min(320px, calc(100vw - 40px))",
                  marginTop: 8,
                }}
              >
                <div className="input-with-icon" style={{ width: "100%" }}>
                  <Lock size={15} className="input-icon-left" />
                  <input
                    type={showRetryPin ? "text" : "password"}
                    placeholder={
                      status === "waiting_approval"
                        ? "O ingresa PIN / contraseña directa"
                        : "Ingresa PIN o contraseña"
                    }
                    value={retryPin}
                    onChange={(e) => setRetryPin(e.target.value)}
                    style={{ width: "100%", paddingRight: 38 }}
                  />
                  <button
                    type="button"
                    className="icon-btn input-icon-right"
                    onClick={() => setShowRetryPin((v) => !v)}
                    title={showRetryPin ? "Ocultar" : "Mostrar"}
                  >
                    {showRetryPin ? <EyeOff size={15} /> : <Eye size={15} />}
                  </button>
                </div>
                <label
                  style={{
                    display: "inline-flex",
                    alignItems: "center",
                    gap: 7,
                    fontSize: 12,
                    color: "#cbd5e1",
                    cursor: "pointer",
                  }}
                >
                  <input
                    type="checkbox"
                    checked={rememberRetryPin}
                    onChange={(e) => setRememberRetryPin(e.target.checked)}
                    style={{ width: 14, height: 14, accentColor: "var(--accent)" }}
                  />
                  Recordar contraseña para este equipo
                </label>
                <div style={{ display: "flex", gap: 8, justifyContent: "center", flexWrap: "wrap" }}>
                  <button
                    type="submit"
                    className="btn btn-primary"
                    style={{ flex: 1 }}
                    disabled={status === "waiting_approval" && !retryPin.trim()}
                  >
                    {status === "waiting_approval"
                      ? "Conectar con PIN/contraseña"
                      : "Reintentar conexión"}
                  </button>
                  {status === "disconnected" && (
                    <button
                      type="button"
                      className="btn btn-secondary"
                      onClick={() => {
                        activePinRef.current = undefined;
                        setStatus("waiting_approval");
                        setStatusDetail("Solicitando aprobación al equipo remoto...");
                        void clientRef.current?.connect({
                          serverUrl,
                          targetDeviceId,
                          viewerName,
                          pin: undefined,
                          authToken,
                          turnUrls: effectivePrefs.turn_urls,
                          turnUsername: effectivePrefs.turn_username,
                          turnCredential: effectivePrefs.turn_credential,
                          forceTurnRelay: effectivePrefs.force_turn_relay,
                        });
                      }}
                    >
                      Solicitar aprobación
                    </button>
                  )}
                  <button
                    type="button"
                    className="btn btn-secondary"
                    onClick={() => {
                      clientRef.current?.disconnect();
                      onExit(statusDetail);
                    }}
                  >
                    Volver al panel
                  </button>
                </div>
              </form>
            )}
          </div>
        )}
      </div>

      {isTouchDevice && permissions.allow_input && (
        <div
          ref={mobileInputRef}
          contentEditable={false}
          inputMode="none"
          tabIndex={-1}
          suppressContentEditableWarning
          className="mobile-kbd-input"
          autoCapitalize="none"
          spellCheck={false}
          onInput={handleMobileTextInput}
          onCompositionStart={() => {
            mobileComposingRef.current = true;
          }}
          onCompositionEnd={(e) => {
            mobileComposingRef.current = false;
            syncMobileTextBuffer(e.currentTarget);
          }}
          onBlur={() => {
            closeAndroidKeyboard();
          }}
          onKeyDown={handleMobileInputKeyDown}
          onPaste={handleMobilePaste}
          role="textbox"
          aria-label="Teclado virtual"
        />
      )}

      {showSpecialKeys && permissions.allow_input && (
        <div className="special-keys-dock">
          <div className="special-keys-row">
            <button
              className="skey-btn accent"
              onClick={openAndroidKeyboard}
            >
              ⌨ Teclado
            </button>
            {getAndroidClipboard() && (
              <button
                className="skey-btn accent"
                onClick={() => getAndroidClipboard()?.openGboardImagePaste()}
                title="Pegar imagen desde el portapapeles de Gboard"
                style={{ display: "inline-flex", alignItems: "center", gap: 4 }}
              >
                <ImageIcon size={13} />
                Imagen
              </button>
            )}
            <button
              className="skey-btn"
              onClick={() => {
                const cur = virtualCursorRef.current;
                clientRef.current?.sendMouseButton("right", true, cur.x, cur.y);
                clientRef.current?.sendMouseButton("right", false, cur.x, cur.y);
              }}
            >
              Clic Der.
            </button>
            <button
              className={`skey-btn ${stickyMods.ctrl ? "active" : ""}`}
              onClick={() => toggleStickyMod("ctrl")}
            >
              Ctrl
            </button>
            <button
              className={`skey-btn ${stickyMods.shift ? "active" : ""}`}
              onClick={() => toggleStickyMod("shift")}
            >
              Shift
            </button>
            <button
              className={`skey-btn ${stickyMods.win ? "active" : ""}`}
              onClick={() => toggleStickyMod("win")}
            >
              Win
            </button>
            <button
              className={`skey-btn ${stickyMods.alt ? "active" : ""}`}
              onClick={() => toggleStickyMod("alt")}
            >
              Alt
            </button>
            <button
              className={`skey-btn ${stickyMods.altGr ? "active" : ""}`}
              onClick={() => toggleStickyMod("altGr")}
            >
              Alt Gr
            </button>
            <button className="skey-btn" onClick={() => tapSpecialKey("Escape", "Escape")}>
              Esc
            </button>
            <button className="skey-btn" onClick={() => tapSpecialKey("Tab", "Tab")}>
              Tab
            </button>
            <button className="skey-btn" onClick={() => tapSpecialKey("Enter", "Enter")}>
              Enter
            </button>
            <button className="skey-btn" onClick={() => tapSpecialKey("Backspace", "Backspace")}>
              ⌫
            </button>
          </div>

          <div className="special-keys-row">
            <button
              className="skey-btn"
              onClick={() => tapCombo([{ code: "ControlLeft", key: "Control" }], "KeyC", "c")}
            >
              Ctrl+C
            </button>
            <button
              className="skey-btn"
              onClick={() => tapCombo([{ code: "ControlLeft", key: "Control" }], "KeyV", "v")}
            >
              Ctrl+V
            </button>
            <button
              className="skey-btn"
              onClick={() => tapCombo([{ code: "ControlLeft", key: "Control" }], "KeyX", "x")}
            >
              Ctrl+X
            </button>
            <button
              className="skey-btn"
              onClick={() => tapCombo([{ code: "ControlLeft", key: "Control" }], "KeyZ", "z")}
            >
              Ctrl+Z
            </button>
            <button
              className="skey-btn"
              onClick={() => tapCombo([{ code: "ControlLeft", key: "Control" }], "KeyY", "y")}
            >
              Ctrl+Y
            </button>
            <button
              className="skey-btn"
              onClick={() => tapCombo([{ code: "ControlLeft", key: "Control" }], "KeyA", "a")}
            >
              Ctrl+A
            </button>
            <button
              className="skey-btn"
              onClick={() => tapCombo([{ code: "ControlLeft", key: "Control" }], "KeyS", "s")}
            >
              Ctrl+S
            </button>
            <button
              className="skey-btn"
              onClick={() => tapCombo([{ code: "ControlLeft", key: "Control" }], "KeyF", "f")}
            >
              Ctrl+F
            </button>
            <button
              className="skey-btn"
              onClick={() => tapCombo([{ code: "AltLeft", key: "Alt" }], "Tab", "Tab")}
            >
              Alt+Tab
            </button>
            <button
              className="skey-btn"
              onClick={() => tapCombo([{ code: "AltLeft", key: "Alt" }], "F4", "F4")}
            >
              Alt+F4
            </button>
            <button
              className="skey-btn"
              onClick={() => tapCombo([{ code: "MetaLeft", key: "Meta" }], "KeyD", "d")}
            >
              Win+D
            </button>
            <button
              className="skey-btn"
              onClick={() => tapCombo([{ code: "MetaLeft", key: "Meta" }], "KeyR", "r")}
            >
              Win+R
            </button>
            <button
              className="skey-btn"
              onClick={() => tapCombo([{ code: "MetaLeft", key: "Meta" }], "KeyE", "e")}
            >
              Win+E
            </button>
            <button
              className="skey-btn"
              onClick={() =>
                tapCombo(
                  [
                    { code: "ControlLeft", key: "Control" },
                    { code: "ShiftLeft", key: "Shift" },
                  ],
                  "Escape",
                  "Escape"
                )
              }
            >
              Ctrl+Shift+Esc
            </button>
          </div>

          <div className="special-keys-row">
            <button className="skey-btn" onClick={() => tapSpecialKey("ArrowLeft", "ArrowLeft")}>
              ←
            </button>
            <button className="skey-btn" onClick={() => tapSpecialKey("ArrowUp", "ArrowUp")}>
              ↑
            </button>
            <button className="skey-btn" onClick={() => tapSpecialKey("ArrowDown", "ArrowDown")}>
              ↓
            </button>
            <button className="skey-btn" onClick={() => tapSpecialKey("ArrowRight", "ArrowRight")}>
              →
            </button>
            <button className="skey-btn" onClick={() => tapSpecialKey("Delete", "Delete")}>
              Supr
            </button>
            <button className="skey-btn" onClick={() => tapSpecialKey("Insert", "Insert")}>
              Insert
            </button>
            <button className="skey-btn" onClick={() => tapSpecialKey("Home", "Home")}>
              Inicio
            </button>
            <button className="skey-btn" onClick={() => tapSpecialKey("End", "End")}>
              Fin
            </button>
            <button className="skey-btn" onClick={() => tapSpecialKey("PageUp", "PageUp")}>
              RePág
            </button>
            <button className="skey-btn" onClick={() => tapSpecialKey("PageDown", "PageDown")}>
              AvPág
            </button>
            <button className="skey-btn" onClick={() => tapSpecialKey("PrintScreen", "PrintScreen")}>
              Impr Pant
            </button>
            <button className="skey-btn" onClick={() => tapSpecialKey("ScrollLock", "ScrollLock")}>
              ScrLck
            </button>
            <button className="skey-btn" onClick={() => tapSpecialKey("Pause", "Pause")}>
              Pausa
            </button>
          </div>

          <div className="special-keys-row">
            {(["F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12"] as const).map(
              (fk) => (
                <button
                  key={fk}
                  className="skey-btn"
                  onClick={() => tapSpecialKey(fk, fk)}
                >
                  {fk}
                </button>
              )
            )}
          </div>
        </div>
      )}

      {chatOpen && (
        <div className="viewer-chat-drawer">
          <div className="viewer-chat-header">
            <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
              <MessageSquare size={14} />
              Chat P2P con {hostName}
            </span>
            <button
              type="button"
              className="icon-btn"
              onClick={() => setChatOpen(false)}
              title="Cerrar chat"
            >
              <X size={14} />
            </button>
          </div>
          <div className="viewer-chat-list">
            {chatMessages.length === 0 ? (
              <div className="viewer-chat-empty">
                Mensajes directos con el equipo remoto
              </div>
            ) : (
              chatMessages.map((m) => (
                <div
                  key={m.id}
                  className={`viewer-chat-msg ${m.isSelf ? "self" : "remote"}`}
                >
                  <div className="viewer-chat-sender">{m.sender}</div>
                  <div>{m.text}</div>
                </div>
              ))
            )}
            <div ref={chatEndRef} />
          </div>
          <form className="viewer-chat-form" onSubmit={handleSendViewerChat}>
            <input
              type="text"
              value={chatInput}
              onChange={(e) => setChatInput(e.target.value)}
              placeholder="Escribe un mensaje..."
            />
            <button type="submit" className="btn btn-primary btn-sm" title="Enviar">
              <Send size={13} />
            </button>
          </form>
        </div>
      )}

      {showBackstage && (
        <BackstageModal
          hostName={hostName}
          sysInfo={backstageSysInfo}
          sysInfoLoading={backstageLoading}
          terminalEntries={backstageEntries}
          actionBanner={backstageBanner}
          onExec={(shell, command) => {
            const reqId = `${Date.now()}-${Math.random().toString(36).slice(2, 6)}`;
            setBackstageEntries((prev) => [
              ...prev.slice(-49),
              { id: reqId, shell, command, running: true },
            ]);
            clientRef.current?.backstageExec(reqId, shell, command);
          }}
          onRefreshSysInfo={() => {
            setBackstageLoading(true);
            if (backstageTimeoutRef.current !== null) {
              window.clearTimeout(backstageTimeoutRef.current);
            }
            backstageTimeoutRef.current = window.setTimeout(() => {
              setBackstageLoading(false);
              setBackstageBanner({
                ok: false,
                message:
                  "Sin respuesta del equipo remoto. Asegúrate de que el equipo remoto también esté actualizado a v0.1.78+.",
              });
            }, 12000);
            clientRef.current?.requestBackstageSysInfo();
          }}
          onKillProcess={(pid) => {
            clientRef.current?.backstageKillProcess(pid);
            window.setTimeout(() => {
              setBackstageLoading(true);
              clientRef.current?.requestBackstageSysInfo();
            }, 900);
          }}
          onServiceAction={(name, action) => {
            clientRef.current?.backstageServiceAction(name, action);
            window.setTimeout(() => {
              setBackstageLoading(true);
              clientRef.current?.requestBackstageSysInfo();
            }, 1200);
          }}
          onSaveMacForWol={(mac) => {
            onSaveMacRef.current?.(targetDeviceId, mac);
            flashToast(`MAC ${mac} guardada para Wake-on-LAN`);
          }}
          onClose={() => setShowBackstage(false)}
        />
      )}

      {showFiles && (
        <FileTransferModal
          currentPath={currentPath}
          parentPath={parentPath}
          entries={entries}
          error={fileError}
          statusMsg={fileStatus}
          transferProgress={transferProgress}
          onNavigate={(path) => clientRef.current?.requestFileList(path)}
          onDownload={(path, isDir) => {
            setFileStatus(isDir ? "Preparando descarga de carpeta..." : "Iniciando descarga...");
            clientRef.current?.requestFileDownload(path);
          }}
          onUploadFiles={async (items, targetDir, label) => {
            setFileStatus(`Subiendo ${label || items[0]?.relPath || "archivos"}...`);
            await clientRef.current?.uploadBrowserFiles(items, targetDir, label);
            clientRef.current?.requestFileList(targetDir);
          }}
          onCancelTransfer={() => clientRef.current?.cancelActiveTransfer()}
          onClose={() => setShowFiles(false)}
        />
      )}

      {viewerToast && (
        <ToastBanner
          message={viewerToast}
          preferences={effectivePrefs}
          theme={theme}
          onDismiss={() => {
            if (viewerToastTimerRef.current !== null) {
              window.clearTimeout(viewerToastTimerRef.current);
              viewerToastTimerRef.current = null;
            }
            setViewerToast(null);
          }}
        />
      )}
    </div>
  );
}
