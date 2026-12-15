use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::splitter::get_part_path;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

fn unique_sibling_path(target: &Path, tag: &str) -> PathBuf {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("output");
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    parent.join(format!(".{file_name}.{}.{seq}.{tag}", std::process::id()))
}

fn write_temp_file(tmp_path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = tmp_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let mut file = File::create_new(tmp_path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

/// 一時ファイルへ書き込み・同期してから `target` へ原子的に置き換えます。
pub fn write_bytes_atomic(target: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = unique_sibling_path(target, "tmp");
    if let Err(err) = write_temp_file(&tmp, bytes) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

/// 複数ファイルを全件ステージングしてから反映し、途中失敗時はロールバックします。
pub fn write_files_staged(entries: &[(PathBuf, &[u8])]) -> io::Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    if entries.len() == 1 {
        return write_bytes_atomic(&entries[0].0, entries[0].1);
    }

    // Stage 1: 全パートを一時ファイルへ完全に書き出す（失敗時は既存ファイルに触れず掃除して終了）
    let mut staged: Vec<(PathBuf, &Path)> = Vec::with_capacity(entries.len());
    for (target, bytes) in entries {
        let tmp = unique_sibling_path(target, "tmp");
        if let Err(err) = write_temp_file(&tmp, bytes) {
            let _ = fs::remove_file(&tmp);
            for (prev_tmp, _) in &staged {
                let _ = fs::remove_file(prev_tmp);
            }
            return Err(err);
        }
        staged.push((tmp, target.as_path()));
    }

    // Stage 2: 既存ファイルを退避しながらリネーム反映。失敗時は新規作成分削除＋退避分を復元。
    let mut backups: Vec<(PathBuf, &Path)> = Vec::new();
    let mut created_new: Vec<&Path> = Vec::new();

    for (idx, (tmp, target)) in staged.iter().enumerate() {
        let is_existing_file = fs::symlink_metadata(target).is_ok_and(|m| m.is_file());
        if is_existing_file {
            let bak = unique_sibling_path(target, "bak");
            if let Err(err) = fs::rename(target, &bak) {
                rollback(&staged[idx..], &created_new, &backups);
                return Err(err);
            }
            backups.push((bak, *target));
        }

        if let Err(err) = fs::rename(tmp, target) {
            rollback(&staged[idx..], &created_new, &backups);
            return Err(err);
        }

        if !is_existing_file {
            created_new.push(*target);
        }
    }

    for (bak, _) in backups {
        let _ = fs::remove_file(bak);
    }
    Ok(())
}

fn rollback(remaining_staged: &[(PathBuf, &Path)], created_new: &[&Path], backups: &[(PathBuf, &Path)]) {
    for &path in created_new {
        let _ = fs::remove_file(path);
    }
    for (bak, orig) in backups.iter().rev() {
        let _ = fs::rename(bak, orig);
    }
    for (tmp, _) in remaining_staged {
        let _ = fs::remove_file(tmp);
    }
}

/// 出力パート群を保存し、UI 表示用の完了メッセージを返します。
pub fn save_output_parts(target_path: &Path, parts: &[String]) -> io::Result<String> {
    if parts.len() <= 1 {
        let text = parts.first().map(String::as_str).unwrap_or("");
        write_bytes_atomic(target_path, text.as_bytes())?;
        return Ok(format!("保存しました: {}", target_path.display()));
    }

    let total = parts.len();
    let mut part_paths = Vec::with_capacity(total);
    for idx in 0..total {
        part_paths.push(get_part_path(target_path, idx + 1, total));
    }
    let first_part = part_paths[0].display().to_string();
    let entries: Vec<(PathBuf, &[u8])> = part_paths
        .into_iter()
        .zip(parts.iter().map(|p| p.as_bytes()))
        .collect();
    write_files_staged(&entries)?;
    Ok(format!(
        "{total} ファイルに分けて保存しました: {first_part} ほか"
    ))
}
