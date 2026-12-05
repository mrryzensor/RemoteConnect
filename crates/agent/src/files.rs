use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use chrono::{DateTime, Utc};
use directories::UserDirs;
use remoteconnect_protocol::{FileEntry, SessionMessage};
use uuid::Uuid;

pub const CHUNK_SIZE: usize = 32 * 1024; // 32 KB raw (~43 KB Base64, safe for WebRTC SCTP DataChannels)

fn is_system_profile_path(p: &Path) -> bool {
    let lower = p.to_string_lossy().to_lowercase();
    lower.contains("systemprofile") || lower.contains("\\windows\\system32")
}

fn public_downloads_fallback() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(pub_dir) = std::env::var("PUBLIC") {
            let trimmed = pub_dir.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed).join("Downloads");
            }
        }
        PathBuf::from(r"C:\Users\Public\Downloads")
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::env::temp_dir()
    }
}

pub fn default_browse_dir() -> PathBuf {
    if let Some(user_dirs) = UserDirs::new() {
        let home = user_dirs.home_dir().to_path_buf();
        if !is_system_profile_path(&home) {
            return home;
        }
    }
    #[cfg(target_os = "windows")]
    {
        let users_dir = PathBuf::from(r"C:\Users");
        if users_dir.exists() {
            return users_dir;
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

pub fn default_download_dir() -> PathBuf {
    if let Some(user_dirs) = UserDirs::new() {
        if let Some(dl) = user_dirs.download_dir() {
            if !is_system_profile_path(dl) {
                return dl.to_path_buf();
            }
        }
        let home = user_dirs.home_dir();
        if !is_system_profile_path(home) {
            return home.to_path_buf();
        }
    }
    public_downloads_fallback()
}

pub fn clipboard_staging_dir() -> PathBuf {
    default_download_dir().join("RemoteConnect")
}

/// Sanitize a relative file or folder path (supporting nested subdirectories like `backups/sub/file.dat`)
/// while strictly preventing path traversal (`..`, absolute paths, drive prefixes).
pub fn sanitize_relative_path(raw: &str) -> PathBuf {
    let normalized = raw.replace('\\', "/");
    let mut out = PathBuf::new();
    for segment in normalized.split('/') {
        let trimmed = segment.trim();
        if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
            continue;
        }
        // Reject drive prefixes like "C:" or invalid filename chars
        let clean: String = trimmed
            .chars()
            .map(|c| match c {
                ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
                c if c.is_control() => '_',
                _ => c,
            })
            .collect();
        let clean = clean.trim_end_matches(|c| c == '.' || c == ' ').to_string();
        if clean.is_empty() || clean == "." || clean == ".." {
            continue;
        }
        for comp in Path::new(&clean).components() {
            if let Component::Normal(os) = comp {
                out.push(os);
            }
        }
    }
    if out.as_os_str().is_empty() {
        out.push("uploaded_file");
    }
    out
}

pub fn list_directory(path: Option<String>) -> SessionMessage {
    let target = match path {
        Some(p) if !p.trim().is_empty() => PathBuf::from(p),
        _ => default_browse_dir(),
    };

    let canonical = target.canonicalize().unwrap_or_else(|_| target.clone());
    let current_path = canonical.to_string_lossy().to_string();
    let parent_path = canonical
        .parent()
        .map(|p| p.to_string_lossy().to_string());

    let read_dir = match fs::read_dir(&canonical) {
        Ok(rd) => rd,
        Err(e) => {
            return SessionMessage::FileListResponse {
                current_path,
                parent_path,
                entries: vec![],
                error: Some(format!("Cannot read directory: {}", e)),
            };
        }
    };

    let mut entries = Vec::new();
    for entry in read_dir.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let meta = entry.metadata().ok();
        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let modified = meta
            .and_then(|m| m.modified().ok())
            .map(|st| {
                let dt: DateTime<Utc> = st.into();
                dt.format("%Y-%m-%d %H:%M").to_string()
            });

        entries.push(FileEntry {
            name,
            path: path.to_string_lossy().to_string(),
            is_dir,
            size,
            modified,
        });
    }

    // Sort directories first, then alphabetically
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    SessionMessage::FileListResponse {
        current_path,
        parent_path,
        entries,
        error: None,
    }
}

#[derive(Debug, Clone)]
pub struct DownloadEntry {
    pub abs_path: PathBuf,
    pub rel_path: String,
    pub size: u64,
    pub is_dir: bool,
}

#[derive(Debug, Clone)]
pub struct DownloadPlan {
    pub batch_root: Option<String>,
    pub entries: Vec<DownloadEntry>,
    pub total_bytes: u64,
}

fn walk_dir_recursive(
    root_abs: &Path,
    rel_prefix: &str,
    entries: &mut Vec<DownloadEntry>,
    total_bytes: &mut u64,
) -> Result<(), String> {
    let rd = fs::read_dir(root_abs)
        .map_err(|e| format!("Cannot read directory '{}': {}", root_abs.display(), e))?;
    let mut children: Vec<_> = rd.flatten().collect();
    children.sort_by_key(|e| e.file_name());

    if children.is_empty() {
        entries.push(DownloadEntry {
            abs_path: root_abs.to_path_buf(),
            rel_path: rel_prefix.to_string(),
            size: 0,
            is_dir: true,
        });
        return Ok(());
    }

    for child in children {
        let child_path = child.path();
        let meta = match fs::symlink_metadata(&child_path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        // Skip symlinks to avoid infinite loops
        if meta.file_type().is_symlink() {
            continue;
        }
        let name = child.file_name().to_string_lossy().to_string();
        let child_rel = if rel_prefix.is_empty() {
            name
        } else {
            format!("{}/{}", rel_prefix, name)
        };
        if meta.is_dir() {
            walk_dir_recursive(&child_path, &child_rel, entries, total_bytes)?;
        } else if meta.is_file() {
            let sz = meta.len();
            *total_bytes = total_bytes.saturating_add(sz);
            entries.push(DownloadEntry {
                abs_path: child_path,
                rel_path: child_rel,
                size: sz,
                is_dir: false,
            });
        }
    }
    Ok(())
}

/// Build a streaming download plan for either a single file or a full directory tree.
pub fn collect_download_plan(path_str: &str) -> Result<DownloadPlan, String> {
    let path = Path::new(path_str);
    let meta = fs::metadata(path).map_err(|e| format!("Cannot access path: {}", e))?;
    let base_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "download".into());

    if meta.is_dir() {
        let mut entries = Vec::new();
        let mut total_bytes = 0u64;
        walk_dir_recursive(path, &base_name, &mut entries, &mut total_bytes)?;
        if entries.is_empty() {
            entries.push(DownloadEntry {
                abs_path: path.to_path_buf(),
                rel_path: base_name.clone(),
                size: 0,
                is_dir: true,
            });
        }
        Ok(DownloadPlan {
            batch_root: Some(base_name),
            entries,
            total_bytes,
        })
    } else {
        let sz = meta.len();
        Ok(DownloadPlan {
            batch_root: None,
            entries: vec![DownloadEntry {
                abs_path: path.to_path_buf(),
                rel_path: base_name,
                size: sz,
                is_dir: false,
            }],
            total_bytes: sz,
        })
    }
}

/// Stream a file or entire folder tree chunk-by-chunk into a bounded async channel (constant ~512 KB RAM
/// even for multi-gigabyte folders).
pub fn stream_download_path_blocking(
    path_str: &str,
    tx: tokio::sync::mpsc::Sender<SessionMessage>,
) -> Result<(), String> {
    let plan = collect_download_plan(path_str)?;
    let batch_id = plan.batch_root.as_ref().map(|_| Uuid::new_v4().to_string());
    let total_files = plan.entries.len() as u32;
    let total_bytes = plan.total_bytes;
    let mut buf = vec![0u8; CHUNK_SIZE];

    for (idx, entry) in plan.entries.iter().enumerate() {
        let is_last_entry = idx + 1 == plan.entries.len();
        let transfer_id = Uuid::new_v4().to_string();

        if entry.is_dir {
            let msg = SessionMessage::FileChunk {
                transfer_id,
                file_name: entry.rel_path.clone(),
                target_dir: None,
                offset: 0,
                total_size: 0,
                data: String::new(),
                is_last: true,
                is_dir: true,
                batch_id: batch_id.clone(),
                batch_root: plan.batch_root.clone(),
                batch_total_files: Some(total_files),
                batch_file_index: Some(idx as u32),
                batch_total_bytes: Some(total_bytes),
                batch_is_last: is_last_entry,
            };
            if tx.blocking_send(msg).is_err() {
                return Ok(());
            }
            continue;
        }

        let mut file = File::open(&entry.abs_path)
            .map_err(|e| format!("Failed to open '{}': {}", entry.rel_path, e))?;

        if entry.size == 0 {
            let msg = SessionMessage::FileChunk {
                transfer_id,
                file_name: entry.rel_path.clone(),
                target_dir: None,
                offset: 0,
                total_size: 0,
                data: String::new(),
                is_last: true,
                is_dir: false,
                batch_id: batch_id.clone(),
                batch_root: plan.batch_root.clone(),
                batch_total_files: Some(total_files),
                batch_file_index: Some(idx as u32),
                batch_total_bytes: Some(total_bytes),
                batch_is_last: is_last_entry,
            };
            if tx.blocking_send(msg).is_err() {
                return Ok(());
            }
            continue;
        }

        let mut offset = 0u64;
        loop {
            let n = file
                .read(&mut buf)
                .map_err(|e| format!("Read error on '{}': {}", entry.rel_path, e))?;
            if n == 0 {
                // File shrank while reading: finalize cleanly
                if offset < entry.size {
                    let msg = SessionMessage::FileChunk {
                        transfer_id: transfer_id.clone(),
                        file_name: entry.rel_path.clone(),
                        target_dir: None,
                        offset,
                        total_size: offset,
                        data: String::new(),
                        is_last: true,
                        is_dir: false,
                        batch_id: batch_id.clone(),
                        batch_root: plan.batch_root.clone(),
                        batch_total_files: Some(total_files),
                        batch_file_index: Some(idx as u32),
                        batch_total_bytes: Some(total_bytes),
                        batch_is_last: is_last_entry,
                    };
                    let _ = tx.blocking_send(msg);
                }
                break;
            }
            let is_last = offset + (n as u64) >= entry.size;
            let msg = SessionMessage::FileChunk {
                transfer_id: transfer_id.clone(),
                file_name: entry.rel_path.clone(),
                target_dir: None,
                offset,
                total_size: entry.size,
                data: B64.encode(&buf[..n]),
                is_last,
                is_dir: false,
                batch_id: batch_id.clone(),
                batch_root: plan.batch_root.clone(),
                batch_total_files: Some(total_files),
                batch_file_index: Some(idx as u32),
                batch_total_bytes: Some(total_bytes),
                batch_is_last: is_last && is_last_entry,
            };
            if tx.blocking_send(msg).is_err() {
                return Ok(());
            }
            offset += n as u64;
            if is_last {
                break;
            }
        }
    }

    Ok(())
}

struct ActiveUpload {
    path: PathBuf,
    file: File,
    cursor: u64,
}

/// Tracks active incoming file uploads from Viewer -> Host using persistent open file handles
/// so multi-gigabyte uploads stream at full disk speed without open/close per chunk.
#[derive(Default)]
pub struct UploadManager {
    active: HashMap<String, ActiveUpload>,
}

impl UploadManager {
    /// Returns `(optional_status_message, optional_completed_file_path)`.
    pub fn handle_chunk(
        &mut self,
        transfer_id: String,
        file_name: String,
        target_dir: Option<String>,
        offset: u64,
        data_b64: String,
        is_last: bool,
        is_dir: bool,
    ) -> (Option<SessionMessage>, Option<PathBuf>) {
        let safe_rel = sanitize_relative_path(&file_name);
        let base_dir = target_dir
            .filter(|d| !d.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(clipboard_staging_dir);

        if is_dir {
            let dest_dir = base_dir.join(&safe_rel);
            if let Err(e) = fs::create_dir_all(&dest_dir) {
                return (
                    Some(SessionMessage::FileTransferStatus {
                        transfer_id,
                        ok: false,
                        message: format!("Failed to create directory: {}", e),
                    }),
                    None,
                );
            }
            return (
                Some(SessionMessage::FileTransferStatus {
                    transfer_id,
                    ok: true,
                    message: format!("Created {}", dest_dir.display()),
                }),
                Some(dest_dir),
            );
        }

        let bytes = match B64.decode(&data_b64) {
            Ok(b) => b,
            Err(e) => {
                self.active.remove(&transfer_id);
                return (
                    Some(SessionMessage::FileTransferStatus {
                        transfer_id,
                        ok: false,
                        message: format!("Invalid base64 chunk: {}", e),
                    }),
                    None,
                );
            }
        };

        if !self.active.contains_key(&transfer_id) {
            let dest_path = base_dir.join(&safe_rel);
            if let Some(parent) = dest_path.parent() {
                if let Err(e) = fs::create_dir_all(parent) {
                    return (
                        Some(SessionMessage::FileTransferStatus {
                            transfer_id,
                            ok: false,
                            message: format!("Failed to create parent directory: {}", e),
                        }),
                        None,
                    );
                }
            }
            match OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(offset == 0)
                .open(&dest_path)
            {
                Ok(file) => {
                    self.active.insert(
                        transfer_id.clone(),
                        ActiveUpload {
                            path: dest_path,
                            file,
                            cursor: 0,
                        },
                    );
                }
                Err(e) => {
                    return (
                        Some(SessionMessage::FileTransferStatus {
                            transfer_id,
                            ok: false,
                            message: format!("Failed to open file for writing: {}", e),
                        }),
                        None,
                    );
                }
            }
        }

        let write_res = if let Some(active) = self.active.get_mut(&transfer_id) {
            (|| -> std::io::Result<()> {
                if active.cursor != offset {
                    active.file.seek(SeekFrom::Start(offset))?;
                    active.cursor = offset;
                }
                if !bytes.is_empty() {
                    active.file.write_all(&bytes)?;
                    active.cursor += bytes.len() as u64;
                }
                if is_last {
                    active.file.flush()?;
                }
                Ok(())
            })()
        } else {
            Ok(())
        };

        if let Err(e) = write_res {
            self.active.remove(&transfer_id);
            return (
                Some(SessionMessage::FileTransferStatus {
                    transfer_id,
                    ok: false,
                    message: format!("Failed to write file: {}", e),
                }),
                None,
            );
        }

        if is_last {
            if let Some(finished) = self.active.remove(&transfer_id) {
                return (
                    Some(SessionMessage::FileTransferStatus {
                        transfer_id,
                        ok: true,
                        message: format!("Saved to {}", finished.path.display()),
                    }),
                    Some(finished.path),
                );
            }
        }

        (None, None)
    }
}
