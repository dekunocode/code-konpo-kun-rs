use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_repr::{Deserialize_repr, Serialize_repr};

/// 梱包結果の形式。C# 版の数値シリアライズ（0: Markdown, 1: PlainText）と互換。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize_repr, Deserialize_repr)]
#[repr(u8)]
pub enum OutputFormat {
    #[default]
    Markdown = 0,
    PlainText = 1,
}

/// 秘密情報を含むファイルの処理方法。C# 版の数値シリアライズ（0: Exclude, 1: Mask, 2: Include）と互換。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize_repr, Deserialize_repr)]
#[repr(u8)]
pub enum SecretHandling {
    Exclude = 0,
    #[default]
    Mask = 1,
    Include = 2,
}

fn default_true() -> bool {
    true
}

fn default_split_tokens() -> usize {
    100_000
}

/// 永続化するアプリ設定。`%LOCALAPPDATA%\Project2Prompt\settings.json` と互換。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct AppSettings {
    #[serde(default)]
    pub last_opened_folders: Vec<String>,
    #[serde(default)]
    pub output_folder: String,
    #[serde(default)]
    pub output_format: OutputFormat,
    #[serde(default)]
    pub secret_handling: SecretHandling,
    #[serde(default = "default_true")]
    pub include_directory_tree: bool,
    #[serde(default = "default_true")]
    pub include_file_info: bool,
    #[serde(default)]
    pub remove_comments: bool,
    #[serde(default = "default_true")]
    pub trim_trailing_whitespace: bool,
    #[serde(default)]
    pub normalize_blank_lines: bool,
    #[serde(default)]
    pub remove_regions: bool,
    #[serde(default)]
    pub add_line_numbers: bool,
    #[serde(default)]
    pub split_output: bool,
    #[serde(default = "default_split_tokens")]
    pub split_tokens: usize,
    #[serde(default)]
    pub additional_excludes: Vec<String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            last_opened_folders: Vec::new(),
            output_folder: String::new(),
            output_format: OutputFormat::Markdown,
            secret_handling: SecretHandling::Mask,
            include_directory_tree: true,
            include_file_info: true,
            remove_comments: false,
            trim_trailing_whitespace: true,
            normalize_blank_lines: false,
            remove_regions: false,
            add_line_numbers: false,
            split_output: false,
            split_tokens: default_split_tokens(),
            additional_excludes: Vec::new(),
        }
    }
}

/// 検出されたプロジェクト種別を表すビットフラグ。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProjectKind(pub u32);

impl ProjectKind {
    pub const NONE: Self = Self(0);
    pub const CSHARP: Self = Self(1);
    pub const VISUAL_BASIC: Self = Self(2);
    pub const PYTHON: Self = Self(4);
    pub const JAVA: Self = Self(8);
    pub const GO: Self = Self(16);
    pub const CPP: Self = Self(32);
    pub const VISUAL_BASIC_6: Self = Self(64);

    pub fn has_flag(self, other: Self) -> bool {
        (self.0 & other.0) == other.0 && other.0 != 0
    }

    pub fn or(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub fn format_detection(self, has_projects: bool) -> String {
        if !has_projects {
            return "未選択".to_string();
        }
        if self == Self::NONE {
            return "汎用 / 判定なし".to_string();
        }
        let mut names = Vec::new();
        if self.has_flag(Self::CSHARP) {
            names.push("C#");
        }
        if self.has_flag(Self::VISUAL_BASIC) {
            names.push("VB.NET");
        }
        if self.has_flag(Self::VISUAL_BASIC_6) {
            names.push("VB6");
        }
        if self.has_flag(Self::PYTHON) {
            names.push("Python");
        }
        if self.has_flag(Self::JAVA) {
            names.push("Java");
        }
        if self.has_flag(Self::GO) {
            names.push("Go");
        }
        if self.has_flag(Self::CPP) {
            names.push("C/C++");
        }
        if names.len() > 1 {
            format!("混在 ({})", names.join(" + "))
        } else if names.len() == 1 {
            names[0].to_string()
        } else {
            "汎用 / 判定なし".to_string()
        }
    }
}

impl std::ops::BitOr for ProjectKind {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for ProjectKind {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

/// 秘密情報候補の位置（UTF-8 バイト位置）と種別。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretFinding {
    pub start: usize,
    pub len: usize,
    pub description: String,
}

/// スキャンされた 1 ファイルと選択状態。
#[derive(Debug, Clone)]
pub struct ProjectFile {
    pub project_name: String,
    pub full_path: PathBuf,
    pub relative_path: String,
    pub content: String,
    pub size: u64,
    pub line_count: usize,
    pub secret_findings: Vec<SecretFinding>,
    pub is_selected: bool,
}

impl ProjectFile {
    pub fn display_relative_path(&self) -> String {
        if self.project_name.is_empty() {
            self.relative_path.clone()
        } else {
            format!("[{}] {}", self.project_name, self.relative_path)
        }
    }

    pub fn has_secrets(&self) -> bool {
        !self.secret_findings.is_empty()
    }

    pub fn secret_summary(&self) -> String {
        let mut counts: HashMap<&str, usize> = HashMap::new();
        let mut order: Vec<&str> = Vec::new();
        for f in &self.secret_findings {
            let desc = f.description.as_str();
            let entry = counts.entry(desc).or_insert_with(|| {
                order.push(desc);
                0
            });
            *entry += 1;
        }
        order
            .into_iter()
            .map(|desc| format!("{desc} ({}件)", counts[desc]))
            .collect::<Vec<_>>()
            .join("、")
    }
}

/// スキャン結果。
#[derive(Debug, Clone)]
pub struct ScanResult {
    pub root_paths: Vec<PathBuf>,
    pub project_kind: ProjectKind,
    pub files: Vec<ProjectFile>,
    pub excluded_file_count: usize,
    pub warnings: Vec<String>,
}

/// 出力に入れる 1 ファイル分の中身。
#[derive(Debug, Clone)]
pub struct ExportBlock {
    pub display_path: String,
    pub content: String,
    pub fence_language: String,
    pub info_comment: Option<String>,
}

/// 見出し・ツリー・ファイルごとのブロックに分けた出力文書。
#[derive(Debug, Clone)]
pub struct ExportDocument {
    pub format: OutputFormat,
    pub title: String,
    pub preamble: String,
    pub blocks: Vec<ExportBlock>,
}

impl ExportDocument {
    /// 1 ファイル分のブロックを文字列化します（改行は LF で統一）。
    pub fn render_block(&self, block: &ExportBlock, continuation: Option<&str>) -> String {
        let path = match continuation {
            Some(c) => format!("{} ({c})", block.display_path),
            None => block.display_path.clone(),
        };
        let mut out = String::new();
        match self.format {
            OutputFormat::Markdown => {
                out.push_str("## File: ");
                out.push_str(&path);
                out.push_str("\n\n");
                if let Some(info) = &block.info_comment {
                    out.push_str(info);
                    out.push('\n');
                }
                let fence = if block.content.contains("```") {
                    "````"
                } else {
                    "```"
                };
                out.push_str(fence);
                out.push_str(&block.fence_language);
                out.push('\n');
                out.push_str(&block.content);
                out.push('\n');
                out.push_str(fence);
                out.push_str("\n\n");
            }
            OutputFormat::PlainText => {
                out.push('\n');
                for _ in 0..72 {
                    out.push('=');
                }
                out.push('\n');
                out.push_str("FILE: ");
                out.push_str(&path);
                out.push('\n');
                for _ in 0..72 {
                    out.push('-');
                }
                out.push('\n');
                out.push_str(&block.content);
                out.push('\n');
            }
        }
        out
    }

    /// すべてを 1 つの文字列につなげます。
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        out.push_str(&self.title);
        out.push('\n');
        out.push_str(&self.preamble);
        for block in &self.blocks {
            out.push_str(&self.render_block(block, None));
        }
        let trimmed = out.trim_end();
        let mut result = trimmed.to_string();
        result.push('\n');
        result
    }
}

/// 統計バーの表示データ。
#[derive(Debug, Clone)]
pub struct ProjectStatistics {
    pub included_files: usize,
    pub excluded_files: usize,
    pub total_lines: usize,
    pub total_characters: usize,
    pub estimated_tokens: usize,
    pub output_estimated_tokens: usize,
    pub output_bytes: usize,
    pub output_parts: usize,
    pub largest_file: String,
    pub most_lines_file: String,
}

impl Default for ProjectStatistics {
    fn default() -> Self {
        Self {
            included_files: 0,
            excluded_files: 0,
            total_lines: 0,
            total_characters: 0,
            estimated_tokens: 0,
            output_estimated_tokens: 0,
            output_bytes: 0,
            output_parts: 0,
            largest_file: "-".to_string(),
            most_lines_file: "-".to_string(),
        }
    }
}
