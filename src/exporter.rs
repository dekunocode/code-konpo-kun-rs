use std::collections::HashSet;
use std::path::Path;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

use regex::Regex;

use crate::models::{AppSettings, ExportBlock, ExportDocument, OutputFormat, ProjectFile, SecretHandling};
use crate::profiles::get_fence_language;
use crate::secrets::mask_secrets;
use crate::tree::build_tree_text;

const CHARS_PER_TOKEN: f64 = 3.5;

static REGION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^[ \t]*#(?:end)?region[^\n]*(?:\n|$)").expect("valid region regex")
});

static BLANK_LINES_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\n{3,}").expect("valid blank lines regex"));

static XML_COMMENT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)<!--.*?-->").expect("valid xml comment regex"));

pub fn estimate_tokens(character_count: usize) -> usize {
    (character_count as f64 / CHARS_PER_TOKEN).ceil() as usize
}

pub fn max_characters_for_tokens(token_count: usize) -> usize {
    (token_count as f64 * CHARS_PER_TOKEN).floor() as usize
}

#[derive(Debug)]
pub enum ExportError {
    Cancelled,
}

enum HeadingKind {
    MultiProject,
    Project,
    Workspace,
}

struct ExportHeading {
    kind: HeadingKind,
    name: String,
    tree_root_name: String,
    is_multi_project: bool,
}

impl ExportHeading {
    fn create(root_paths: &[String], files: &[&ProjectFile]) -> Self {
        let mut seen = HashSet::new();
        let mut project_names = Vec::new();
        for f in files {
            if !f.project_name.is_empty() && seen.insert(f.project_name.to_ascii_lowercase()) {
                project_names.push(f.project_name.clone());
            }
        }

        if project_names.len() > 1 {
            return Self {
                kind: HeadingKind::MultiProject,
                name: project_names.join(", "),
                tree_root_name: "Workspace".to_string(),
                is_multi_project: true,
            };
        }

        if project_names.len() == 1 {
            return Self {
                kind: HeadingKind::Project,
                name: project_names[0].clone(),
                tree_root_name: project_names[0].clone(),
                is_multi_project: false,
            };
        }

        if root_paths.len() == 1 {
            let trimmed = root_paths[0].trim_end_matches(['\\', '/']);
            let name = Path::new(trimmed)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(trimmed)
                .to_string();
            return Self {
                kind: HeadingKind::Project,
                name: name.clone(),
                tree_root_name: name,
                is_multi_project: false,
            };
        }

        Self {
            kind: HeadingKind::Workspace,
            name: String::new(),
            tree_root_name: "Workspace".to_string(),
            is_multi_project: false,
        }
    }

    fn display_path(&self, file: &ProjectFile) -> String {
        if self.is_multi_project && !file.project_name.is_empty() {
            format!("{}/{}", file.project_name, file.relative_path)
        } else {
            file.relative_path.clone()
        }
    }
}

pub fn build_export_document(
    root_paths: &[String],
    files: &[&ProjectFile],
    settings: &AppSettings,
    cancel: &AtomicBool,
) -> Result<ExportDocument, ExportError> {
    let heading = ExportHeading::create(root_paths, files);
    let mut sorted = files.to_vec();
    sorted.sort_by(|a, b| {
        a.project_name
            .to_ascii_lowercase()
            .cmp(&b.project_name.to_ascii_lowercase())
            .then_with(|| {
                a.relative_path
                    .to_ascii_lowercase()
                    .cmp(&b.relative_path.to_ascii_lowercase())
            })
    });

    let title = match settings.output_format {
        OutputFormat::Markdown => match heading.kind {
            HeadingKind::MultiProject => format!("# Workspace Projects: {}", heading.name),
            HeadingKind::Project => format!("# Project: {}", heading.name),
            HeadingKind::Workspace => "# Workspace".to_string(),
        },
        OutputFormat::PlainText => match heading.kind {
            HeadingKind::MultiProject => format!("WORKSPACE PROJECTS: {}", heading.name),
            HeadingKind::Project => format!("PROJECT: {}", heading.name),
            HeadingKind::Workspace => "WORKSPACE".to_string(),
        },
    };

    let mut preamble = String::new();
    match settings.output_format {
        OutputFormat::Markdown => {
            preamble.push('\n');
            if settings.include_directory_tree {
                preamble.push_str("## Directory Tree\n\n```text\n");
                preamble.push_str(&build_tree_text(&heading.tree_root_name, &sorted));
                preamble.push_str("\n```\n\n");
            }
        }
        OutputFormat::PlainText => {
            if settings.include_directory_tree {
                for _ in 0..72 {
                    preamble.push('=');
                }
                preamble.push('\n');
                preamble.push_str(&build_tree_text(&heading.tree_root_name, &sorted));
                preamble.push('\n');
            }
        }
    }

    let mut blocks = Vec::with_capacity(sorted.len());
    for file in sorted {
        if cancel.load(Ordering::Relaxed) {
            return Err(ExportError::Cancelled);
        }
        let info_comment = match (settings.output_format, settings.include_file_info) {
            (OutputFormat::Markdown, true) => {
                Some(format!("<!-- lines: {}, bytes: {} -->", file.line_count, file.size))
            }
            _ => None,
        };
        let fence_language = match settings.output_format {
            OutputFormat::Markdown => get_fence_language(&file.relative_path).to_string(),
            OutputFormat::PlainText => String::new(),
        };
        blocks.push(ExportBlock {
            display_path: heading.display_path(file),
            content: process_file_text(file, settings),
            fence_language,
            info_comment,
        });
    }

    Ok(ExportDocument {
        format: settings.output_format,
        title,
        preamble,
        blocks,
    })
}

pub fn process_file_text(file: &ProjectFile, settings: &AppSettings) -> String {
    let mut text = if settings.secret_handling == SecretHandling::Mask {
        mask_secrets(&file.content, &file.secret_findings)
    } else {
        file.content.clone()
    };
    text = text.replace("\r\n", "\n").replace('\r', "\n");

    if settings.remove_comments {
        let ext = Path::new(&file.relative_path)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{}", e.to_ascii_lowercase()))
            .unwrap_or_default();
        text = remove_comments(&text, &ext);
    }

    if settings.remove_regions {
        text = REGION_RE.replace_all(&text, "").into_owned();
    }

    if settings.trim_trailing_whitespace {
        text = text
            .split('\n')
            .map(str::trim_end)
            .collect::<Vec<_>>()
            .join("\n");
    }

    if settings.normalize_blank_lines {
        text = BLANK_LINES_RE.replace_all(&text, "\n\n").into_owned();
    }

    if settings.add_line_numbers {
        let lines: Vec<&str> = text.split('\n').collect();
        let width = lines.len().to_string().len().max(1);
        text = lines
            .into_iter()
            .enumerate()
            .map(|(idx, line)| format!("{:>width$} | {line}", idx + 1))
            .collect::<Vec<_>>()
            .join("\n");
    }

    text.trim_end_matches('\n').to_string()
}

pub fn remove_comments(text: &str, ext: &str) -> String {
    match ext {
        ".cs" => remove_c_style(text, true, false),
        ".java" | ".gradle" | ".kts" => remove_c_style(text, false, false),
        ".c" | ".h" | ".cpp" | ".cc" | ".cxx" | ".hpp" | ".hh" | ".hxx" | ".inl" | ".ipp" => {
            remove_c_style(text, false, false)
        }
        ".go" => remove_c_style(text, false, true),
        ".vb" | ".bas" | ".cls" | ".frm" | ".ctl" | ".dsr" | ".pag" | ".dob" => {
            remove_vb_comments(text)
        }
        ".py" | ".pyi" => remove_python_comments(text),
        ".xaml" | ".xml" | ".csproj" | ".vbproj" | ".vcxproj" | ".filters" | ".props"
        | ".targets" | ".resx" => XML_COMMENT_RE.replace_all(text, "").into_owned(),
        _ => text.to_string(),
    }
}

fn remove_c_style(text: &str, allow_verbatim: bool, allow_raw_backtick: bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    let mut result = String::with_capacity(text.len());
    let mut in_string = false;
    let mut in_char = false;
    let mut in_verbatim = false;
    let mut in_block_comment = false;

    let mut i = 0;
    while i < len {
        let current = chars[i];
        let next = if i + 1 < len { chars[i + 1] } else { '\0' };

        if in_block_comment {
            if current == '*' && next == '/' {
                in_block_comment = false;
                i += 2;
                continue;
            } else if current == '\n' {
                result.push('\n');
            }
            i += 1;
            continue;
        }

        if !in_string && !in_char && current == '/' && next == '/' {
            while i < len && chars[i] != '\n' {
                i += 1;
            }
            if i < len {
                result.push('\n');
            }
            i += 1;
            continue;
        }

        if !in_string && !in_char && current == '/' && next == '*' {
            in_block_comment = true;
            i += 2;
            continue;
        }

        if allow_raw_backtick && !in_string && !in_char && current == '`' {
            let mut end = i + 1;
            while end < len && chars[end] != '`' {
                end += 1;
            }
            if end >= len {
                end = len - 1;
            }
            for &ch in &chars[i..=end] {
                result.push(ch);
            }
            i = end + 1;
            continue;
        }

        result.push(current);
        if !in_char && current == '"' {
            if in_verbatim && next == '"' {
                result.push(next);
                i += 2;
                continue;
            }
            if i == 0 || chars[i - 1] != '\\' || in_verbatim {
                in_string = !in_string;
                if !in_string {
                    in_verbatim = false;
                }
            }
        } else if !in_string && current == '\'' && (i == 0 || chars[i - 1] != '\\') {
            in_char = !in_char;
        } else if allow_verbatim && !in_string && !in_char && current == '@' && next == '"' {
            in_verbatim = true;
        }

        i += 1;
    }

    result
}

fn remove_vb_comments(text: &str) -> String {
    text.split('\n')
        .map(|line| {
            let chars: Vec<char> = line.chars().collect();
            let mut in_string = false;
            let mut at_statement_start = true;
            for (idx, &ch) in chars.iter().enumerate() {
                if ch == '"' {
                    in_string = !in_string;
                    at_statement_start = false;
                    continue;
                }
                if in_string {
                    continue;
                }
                if ch == '\'' {
                    return chars[..idx].iter().collect::<String>();
                }
                if ch == ':' {
                    at_statement_start = true;
                    continue;
                }
                if ch.is_whitespace() {
                    continue;
                }
                if at_statement_start && is_rem_keyword(&chars, idx) {
                    return chars[..idx].iter().collect::<String>();
                }
                at_statement_start = false;
            }
            line.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_rem_keyword(chars: &[char], idx: usize) -> bool {
    if chars.len() < idx + 3 {
        return false;
    }
    chars[idx].eq_ignore_ascii_case(&'r')
        && chars[idx + 1].eq_ignore_ascii_case(&'e')
        && chars[idx + 2].eq_ignore_ascii_case(&'m')
        && (chars.len() == idx + 3 || chars[idx + 3].is_whitespace())
}

fn remove_python_comments(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let len = chars.len();
    let mut result = String::with_capacity(text.len());
    let mut quote = '\0';
    let mut triple_quote = '\0';

    let mut i = 0;
    while i < len {
        let current = chars[i];
        if triple_quote != '\0' {
            result.push(current);
            if current == triple_quote
                && i + 2 < len
                && chars[i + 1] == current
                && chars[i + 2] == current
            {
                result.push(current);
                result.push(current);
                i += 3;
                triple_quote = '\0';
                continue;
            }
            i += 1;
            continue;
        }

        if quote == '\0' && (current == '\'' || current == '"') {
            if i + 2 < len && chars[i + 1] == current && chars[i + 2] == current {
                triple_quote = current;
                result.push(current);
                result.push(current);
                result.push(current);
                i += 3;
                continue;
            }
            quote = current;
        } else if quote != '\0' && current == quote && (i == 0 || chars[i - 1] != '\\') {
            quote = '\0';
        } else if quote == '\0' && current == '#' {
            while i < len && chars[i] != '\n' {
                i += 1;
            }
            if i < len {
                result.push('\n');
            }
            i += 1;
            continue;
        }

        result.push(current);
        i += 1;
    }

    result
}
