use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::filter::FileFilter;
use crate::models::{AppSettings, ProjectFile, ProjectKind, ScanResult, SecretFinding, SecretHandling};
use crate::profiles::{detect_project_kind, is_included};
use crate::secrets::{is_sensitive_file_name, scan_secrets};

const MAXIMUM_FILE_SIZE: u64 = 5 * 1024 * 1024;
const BINARY_PROBE_BYTES: usize = 4096;

#[derive(Debug)]
pub enum ScanError {
    Cancelled,
}

pub fn normalize_folder_path(path: &Path) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut s = abs.to_string_lossy().to_string();
    let min_len = if cfg!(windows) { 3 } else { 1 };
    while s.len() > min_len && s.chars().last().is_some_and(std::path::is_separator) {
        s.pop();
    }
    PathBuf::from(s)
}

/// OS のファイルシステム特性に合わせてパス同一性比較用のキーを返します。
pub fn path_identity_key(path: &Path) -> String {
    let s = path.to_string_lossy();
    if cfg!(any(windows, target_os = "macos")) {
        s.to_ascii_lowercase()
    } else {
        s.into_owned()
    }
}

pub fn scan_projects(
    root_paths: &[PathBuf],
    settings: &AppSettings,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(&str),
) -> Result<ScanResult, ScanError> {
    let mut seen_roots = HashSet::new();
    let mut distinct_roots = Vec::new();
    for raw in root_paths {
        if raw.as_os_str().is_empty() {
            continue;
        }
        let full = normalize_folder_path(raw);
        let key = path_identity_key(&full);
        if seen_roots.insert(key) {
            distinct_roots.push(full);
        }
    }

    if distinct_roots.is_empty() {
        return Ok(ScanResult {
            root_paths: Vec::new(),
            project_kind: ProjectKind::NONE,
            files: Vec::new(),
            excluded_file_count: 0,
            warnings: Vec::new(),
        });
    }

    let filter = FileFilter::from_settings(settings);
    let mut warnings = Vec::new();
    let mut files = Vec::new();
    let mut total_excluded = 0usize;
    let mut total_project_kind = ProjectKind::NONE;
    let mut valid_roots = Vec::new();
    let mut progress_counter = 0usize;

    for root in distinct_roots {
        if cancel.load(Ordering::Relaxed) {
            return Err(ScanError::Cancelled);
        }

        if !root.is_dir() {
            warnings.push(format!("フォルダが見つかりません: {}", root.display()));
            continue;
        }

        valid_roots.push(root.clone());
        let project_name = root
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| root.to_string_lossy().to_string());

        let candidates = enumerate_files(&root, &mut warnings, cancel)?;
        let relative_paths: Vec<String> = candidates
            .iter()
            .map(|p| {
                p.strip_prefix(&root)
                    .unwrap_or(p)
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();

        let rel_refs: Vec<&str> = relative_paths.iter().map(String::as_str).collect();
        let project_kind = detect_project_kind(rel_refs);
        total_project_kind |= project_kind;

        for (path, relative_path) in candidates.into_iter().zip(relative_paths) {
            if cancel.load(Ordering::Relaxed) {
                return Err(ScanError::Cancelled);
            }

            progress_counter += 1;
            if progress_counter == 1 || progress_counter.is_multiple_of(32) {
                on_progress(&format!("解析中 [{project_name}]: {relative_path}"));
            }

            let sensitive_file_name = is_sensitive_file_name(&relative_path);
            if filter.is_excluded(&relative_path)
                || (!is_included(&relative_path, project_kind) && !sensitive_file_name)
            {
                total_excluded += 1;
                continue;
            }

            if sensitive_file_name && settings.secret_handling == SecretHandling::Exclude {
                total_excluded += 1;
                warnings.push(format!(
                    "秘密情報ファイルを除外しました: [{project_name}] {relative_path}"
                ));
                continue;
            }

            let meta = match fs::metadata(&path) {
                Ok(m) => m,
                Err(err) => {
                    total_excluded += 1;
                    warnings.push(format!(
                        "読み込みをスキップしました: [{project_name}] {relative_path} ({err})"
                    ));
                    continue;
                }
            };

            let file_size = meta.len();
            if file_size > MAXIMUM_FILE_SIZE {
                total_excluded += 1;
                warnings.push(format!(
                    "巨大ファイルを除外しました: [{project_name}] {relative_path}"
                ));
                continue;
            }

            let bytes = match read_file_bytes(&path) {
                Ok(b) => b,
                Err(err) => {
                    total_excluded += 1;
                    warnings.push(format!(
                        "読み込みをスキップしました: [{project_name}] {relative_path} ({err})"
                    ));
                    continue;
                }
            };

            let probe_len = bytes.len().min(BINARY_PROBE_BYTES);
            if bytes[..probe_len].contains(&0) {
                total_excluded += 1;
                warnings.push(format!(
                    "バイナリファイルを除外しました: [{project_name}] {relative_path}"
                ));
                continue;
            }

            let content = decode_text(&bytes);
            let mut findings = scan_secrets(&content);
            if sensitive_file_name {
                findings.push(SecretFinding {
                    start: 0,
                    len: 0,
                    description: "秘密情報ファイル".to_string(),
                });
            }

            if settings.secret_handling == SecretHandling::Exclude && !findings.is_empty() {
                total_excluded += 1;
                warnings.push(format!(
                    "秘密情報候補を含むため除外しました: [{project_name}] {relative_path}"
                ));
                continue;
            }

            let line_count = count_lines(&content);
            files.push(ProjectFile {
                project_name: project_name.clone(),
                full_path: path,
                relative_path,
                content,
                size: file_size,
                line_count,
                secret_findings: findings,
                is_selected: true,
            });
        }
    }

    files.sort_by(|a, b| {
        a.project_name
            .to_ascii_lowercase()
            .cmp(&b.project_name.to_ascii_lowercase())
            .then_with(|| a.project_name.cmp(&b.project_name))
            .then_with(|| {
                a.relative_path
                    .to_ascii_lowercase()
                    .cmp(&b.relative_path.to_ascii_lowercase())
            })
            .then_with(|| a.relative_path.cmp(&b.relative_path))
    });

    Ok(ScanResult {
        root_paths: valid_roots,
        project_kind: total_project_kind,
        files,
        excluded_file_count: total_excluded,
        warnings,
    })
}

fn enumerate_files(
    root: &Path,
    warnings: &mut Vec<String>,
    cancel: &AtomicBool,
) -> Result<Vec<PathBuf>, ScanError> {
    let mut results = Vec::new();
    let mut pending = vec![root.to_path_buf()];

    while let Some(dir) = pending.pop() {
        if cancel.load(Ordering::Relaxed) {
            return Err(ScanError::Cancelled);
        }

        let entries = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(err) => {
                let rel = dir
                    .strip_prefix(root)
                    .unwrap_or(&dir)
                    .to_string_lossy()
                    .to_string();
                warnings.push(format!("フォルダをスキップしました: {rel} ({err})"));
                continue;
            }
        };

        let mut child_dirs = Vec::new();
        for entry_res in entries {
            let entry = match entry_res {
                Ok(e) => e,
                Err(err) => {
                    let rel = dir
                        .strip_prefix(root)
                        .unwrap_or(&dir)
                        .to_string_lossy()
                        .to_string();
                    warnings.push(format!("エントリを読み取れません: {rel} ({err})"));
                    continue;
                }
            };
            let path = entry.path();
            let meta = match fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(err) => {
                    let rel = path
                        .strip_prefix(root)
                        .unwrap_or(&path)
                        .to_string_lossy()
                        .to_string();
                    warnings.push(format!("フォルダ情報を読み取れません: {rel} ({err})"));
                    continue;
                }
            };

            if is_reparse_or_symlink(&meta) {
                if meta.is_dir() || meta.file_type().is_symlink() {
                    let rel = path
                        .strip_prefix(root)
                        .unwrap_or(&path)
                        .to_string_lossy()
                        .to_string();
                    warnings.push(format!("シンボリックリンクをスキップしました: {rel}"));
                }
                continue;
            }

            if meta.is_dir() {
                child_dirs.push(path);
            } else if meta.is_file() {
                results.push(path);
            }
        }

        for child in child_dirs {
            pending.push(child);
        }
    }

    Ok(results)
}

#[cfg(windows)]
fn is_reparse_or_symlink(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(not(windows))]
fn is_reparse_or_symlink(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

fn read_file_bytes(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    Ok(buf)
}

fn decode_text(bytes: &[u8]) -> String {
    let without_bom = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if let Ok(utf8) = std::str::from_utf8(without_bom) {
        return utf8.to_string();
    }
    let (decoded, _) = encoding_rs::SHIFT_JIS.decode_without_bom_handling(bytes);
    decoded.into_owned()
}

fn count_lines(content: &str) -> usize {
    if content.is_empty() {
        0
    } else {
        content.bytes().filter(|&b| b == b'\n').count() + 1
    }
}
