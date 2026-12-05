import { useRef } from "react";
import {
  ArrowUp,
  Download,
  File as FileIcon,
  Folder,
  FolderUp,
  RefreshCw,
  Upload,
  X,
} from "lucide-react";
import { formatBytes, type FileEntry, type TransferProgress } from "../types";

interface Props {
  currentPath: string;
  parentPath: string | null;
  entries: FileEntry[];
  error: string | null;
  statusMsg: string | null;
  transferProgress?: TransferProgress | null;
  onNavigate: (path?: string) => void;
  onDownload: (path: string, isDir?: boolean) => void;
  onUploadFiles: (items: { file: File; relPath: string }[], targetDir: string, label?: string) => void;
  onCancelTransfer?: () => void;
  onClose: () => void;
}

export function FileTransferModal({
  currentPath,
  parentPath,
  entries,
  error,
  statusMsg,
  transferProgress,
  onNavigate,
  onDownload,
  onUploadFiles,
  onCancelTransfer,
  onClose,
}: Props) {
  const fileInputRef = useRef<HTMLInputElement>(null);
  const folderInputRef = useRef<HTMLInputElement>(null);

  const pct =
    transferProgress && transferProgress.totalBytes > 0
      ? Math.min(100, Math.round((transferProgress.transferredBytes / transferProgress.totalBytes) * 100))
      : 0;

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal-card wide" onClick={(e) => e.stopPropagation()}>
        <div className="modal-header">
          <h3>
            <Folder size={18} color="var(--accent)" />
            Transferencia de archivos y carpetas (E2E)
          </h3>
          <button className="icon-btn" onClick={onClose}>
            <X size={18} />
          </button>
        </div>

        <div style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap" }}>
          <button
            className="btn btn-secondary btn-sm"
            disabled={!parentPath}
            onClick={() => parentPath && onNavigate(parentPath)}
            title="Subir nivel"
          >
            <ArrowUp size={14} />
          </button>
          <input
            style={{ flex: 1, minWidth: 160, fontSize: 13 }}
            value={currentPath}
            readOnly
            placeholder="Cargando directorio remoto..."
          />
          <button
            className="btn btn-secondary btn-sm"
            onClick={() => onNavigate(currentPath || undefined)}
            title="Actualizar"
          >
            <RefreshCw size={14} />
          </button>
          <button
            className="btn btn-primary btn-sm"
            onClick={() => fileInputRef.current?.click()}
            disabled={Boolean(transferProgress)}
            title="Subir uno o varios archivos"
          >
            <Upload size={14} />
            Subir archivo
          </button>
          <button
            className="btn btn-secondary btn-sm"
            onClick={() => folderInputRef.current?.click()}
            disabled={Boolean(transferProgress)}
            title="Subir una carpeta completa (incluye subcarpetas y archivos grandes)"
          >
            <FolderUp size={14} />
            Subir carpeta
          </button>
          <input
            ref={fileInputRef}
            type="file"
            multiple
            style={{ display: "none" }}
            onChange={(e) => {
              const list = Array.from(e.target.files || []);
              if (list.length > 0) {
                const items = list.map((f) => ({ file: f, relPath: f.name }));
                onUploadFiles(
                  items,
                  currentPath,
                  list.length === 1 ? list[0].name : `${list.length} archivos`
                );
                e.target.value = "";
              }
            }}
          />
          <input
            ref={folderInputRef}
            type="file"
            multiple
            {...({ webkitdirectory: "", directory: "" } as Record<string, string>)}
            style={{ display: "none" }}
            onChange={(e) => {
              const list = Array.from(e.target.files || []);
              if (list.length > 0) {
                const items = list.map((f) => ({
                  file: f,
                  relPath: (f as File & { webkitRelativePath?: string }).webkitRelativePath || f.name,
                }));
                const rootName = items[0].relPath.split("/")[0] || "Carpeta";
                onUploadFiles(items, currentPath, rootName);
                e.target.value = "";
              }
            }}
          />
        </div>

        {transferProgress && (
          <div
            style={{
              padding: "10px 12px",
              borderRadius: 10,
              background: "var(--bg-elevated)",
              border: "1px solid var(--border)",
              display: "flex",
              flexDirection: "column",
              gap: 6,
            }}
          >
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, fontSize: 12.5 }}>
              <strong style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                {transferProgress.direction === "upload" ? "Subiendo" : "Descargando"}: {transferProgress.label}
              </strong>
              <div style={{ display: "flex", alignItems: "center", gap: 8, flexShrink: 0 }}>
                <span style={{ color: "var(--text-secondary)", fontVariantNumeric: "tabular-nums" }}>
                  {pct}% · {formatBytes(transferProgress.transferredBytes)} / {formatBytes(transferProgress.totalBytes)}
                  {transferProgress.speedBps > 0 ? ` · ${formatBytes(transferProgress.speedBps)}/s` : ""}
                </span>
                {onCancelTransfer && (
                  <button className="btn btn-secondary btn-sm" onClick={onCancelTransfer}>
                    Cancelar
                  </button>
                )}
              </div>
            </div>
            <div style={{ height: 6, borderRadius: 999, background: "var(--border)", overflow: "hidden" }}>
              <div
                style={{
                  width: `${pct}%`,
                  height: "100%",
                  background: "var(--accent)",
                  transition: "width 120ms linear",
                }}
              />
            </div>
            <div
              style={{
                fontSize: 11.5,
                color: "var(--text-muted)",
                overflow: "hidden",
                textOverflow: "ellipsis",
                whiteSpace: "nowrap",
              }}
            >
              Archivo {transferProgress.fileIndex}/{transferProgress.totalFiles}: {transferProgress.currentFile}
            </div>
          </div>
        )}

        {error && (
          <div style={{ color: "#f87171", fontSize: 13 }}>{error}</div>
        )}
        {statusMsg && (
          <div style={{ color: "#4ade80", fontSize: 13 }}>{statusMsg}</div>
        )}

        <div className="file-list">
          {entries.length === 0 ? (
            <div
              style={{
                padding: 32,
                textAlign: "center",
                color: "var(--text-muted)",
                fontSize: 13,
              }}
            >
              Directorio vacío o cargando...
            </div>
          ) : (
            entries.map((entry) => (
              <div key={entry.path} className="file-row">
                <div
                  className={`file-name ${entry.is_dir ? "dir" : ""}`}
                  onClick={() => entry.is_dir && onNavigate(entry.path)}
                  title={entry.name}
                >
                  {entry.is_dir ? (
                    <Folder size={15} color="var(--accent)" />
                  ) : (
                    <FileIcon size={15} color="var(--text-muted)" />
                  )}
                  <span>{entry.name}</span>
                </div>
                <div style={{ color: "var(--text-secondary)", textAlign: "right" }}>
                  {entry.is_dir ? "Carpeta" : formatBytes(entry.size)}
                </div>
                <div style={{ color: "var(--text-muted)", fontSize: 12 }}>
                  {entry.modified ?? ""}
                </div>
                <div>
                  <button
                    className="btn btn-secondary btn-sm"
                    onClick={() => onDownload(entry.path, entry.is_dir)}
                    title={entry.is_dir ? "Descargar carpeta completa" : "Descargar archivo"}
                  >
                    <Download size={13} />
                  </button>
                </div>
              </div>
            ))
          )}
        </div>
      </div>
    </div>
  );
}
