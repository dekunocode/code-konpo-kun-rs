use std::path::{Path, PathBuf};

use crate::models::{ExportBlock, ExportDocument, OutputFormat};

pub const MINIMUM_MAX_CHARACTERS: usize = 4 * 1024;
const PLACEHOLDER_NUMBER: &str = "999";

#[derive(Clone)]
struct Unit {
    label: String,
    text: String,
    char_len: usize,
    list_line_char_len: usize,
}

impl Unit {
    fn new(label: String, text: String) -> Self {
        let char_len = text.chars().count();
        let list_line_char_len = format!("- {label}\n").chars().count();
        Self {
            label,
            text,
            char_len,
            list_line_char_len,
        }
    }
}

pub fn split_document(document: &ExportDocument, max_characters: usize) -> Vec<String> {
    let max_chars = max_characters.max(MINIMUM_MAX_CHARACTERS);
    let whole = document.to_text();
    if whole.chars().count() <= max_chars {
        return vec![whole];
    }

    let units = create_units(document, max_chars);
    let groups = pack(document, &units, max_chars);
    let total_parts = groups.len();
    groups
        .iter()
        .enumerate()
        .map(|(idx, group)| render_part(document, idx + 1, total_parts, group))
        .collect()
}

pub fn get_part_path(path: &Path, part_number: usize, part_count: usize) -> PathBuf {
    let width = part_count.to_string().len().max(2);
    let directory = path.parent();
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("project-context");
    let ext = path.extension().and_then(|e| e.to_str());
    let file_name = match ext {
        Some(e) if !e.is_empty() => {
            format!("{stem}_part{part_number:0>width$}of{part_count:0>width$}.{e}")
        }
        _ => format!("{stem}_part{part_number:0>width$}of{part_count:0>width$}"),
    };
    match directory {
        Some(dir) if !dir.as_os_str().is_empty() => dir.join(file_name),
        _ => PathBuf::from(file_name),
    }
}

fn continuation_text(number: &str, count: &str) -> String {
    format!("part {number}/{count} of this file")
}

fn create_units(document: &ExportDocument, max_chars: usize) -> Vec<Unit> {
    let preamble_len = document.preamble.chars().count();
    let later_break_len = if document.format == OutputFormat::Markdown {
        1
    } else {
        0
    };
    let mut units = Vec::new();
    let placeholder_cont = continuation_text(PLACEHOLDER_NUMBER, PLACEHOLDER_NUMBER);

    for block in &document.blocks {
        let text = document.render_block(block, None);
        let placeholder_label = format!("{} ({placeholder_cont})", block.display_path);
        let header_len = header_length(document, [&placeholder_label]);
        let part1_budget = max_chars
            .saturating_sub(header_len)
            .saturating_sub(preamble_len.max(later_break_len));
        let later_budget = max_chars
            .saturating_sub(header_len)
            .saturating_sub(later_break_len);

        if text.chars().count() <= part1_budget {
            units.push(Unit::new(block.display_path.clone(), text));
            continue;
        }

        // フェンス・見出しの実オーバーヘッド（``` を含む場合は ```` フェンス分を反映）
        let probe_content = if block.content.contains("```") {
            "```"
        } else {
            ""
        };
        let probe_block = ExportBlock {
            display_path: block.display_path.clone(),
            content: probe_content.to_string(),
            fence_language: block.fence_language.clone(),
            info_comment: block.info_comment.clone(),
        };
        let overhead = document
            .render_block(&probe_block, Some(&placeholder_cont))
            .chars()
            .count()
            .saturating_sub(probe_content.len());

        let (effective_budget, sep_len) = if part1_budget > overhead {
            (part1_budget, preamble_len.max(later_break_len))
        } else {
            (later_budget, later_break_len)
        };
        let mut content_budget = effective_budget.saturating_sub(overhead).max(1);

        let mut built_units = Vec::new();
        for attempt in 0..4 {
            let chunks = split_content(&block.content, content_budget);
            let total_chunks = chunks.len().to_string();
            let mut candidate_units = Vec::with_capacity(chunks.len());
            let mut max_excess = 0usize;

            for (idx, chunk) in chunks.into_iter().enumerate() {
                let cont = continuation_text(&(idx + 1).to_string(), &total_chunks);
                let label = format!("{} ({cont})", block.display_path);
                let chunk_block = ExportBlock {
                    display_path: block.display_path.clone(),
                    content: chunk,
                    fence_language: block.fence_language.clone(),
                    info_comment: block.info_comment.clone(),
                };
                let rendered = document.render_block(&chunk_block, Some(&cont));
                let unit = Unit::new(label, rendered);

                let part_num_digits = total_chunks.len().max(PLACEHOLDER_NUMBER.len());
                let sample_num = "9".repeat(part_num_digits);
                let actual_header_len = render_header(
                    document,
                    &sample_num,
                    &sample_num,
                    [unit.label.as_str()],
                )
                .chars()
                .count();
                let estimated_part_len = actual_header_len + sep_len + unit.char_len;
                max_excess = max_excess.max(estimated_part_len.saturating_sub(max_chars));
                candidate_units.push(unit);
            }

            built_units = candidate_units;
            if max_excess == 0 || content_budget <= 1 || attempt == 3 {
                break;
            }
            content_budget = content_budget.saturating_sub(max_excess).max(1);
        }

        units.extend(built_units);
    }

    units
}

fn pack<'a>(document: &ExportDocument, units: &'a [Unit], max_chars: usize) -> Vec<Vec<&'a Unit>> {
    let preamble_len = document.preamble.chars().count();
    let later_break_len = if document.format == OutputFormat::Markdown {
        1
    } else {
        0
    };
    let base_header_len = header_length(document, std::iter::empty::<&str>());
    let mut groups: Vec<Vec<&Unit>> = Vec::new();
    let mut current: Vec<&Unit> = Vec::new();
    let mut current_len = 0usize;

    for unit in units {
        let sep_len = if groups.is_empty() {
            preamble_len
        } else {
            later_break_len
        };
        let size = base_header_len
            + sep_len
            + current_len
            + unit.char_len
            + unit.list_line_char_len;
        if !current.is_empty() && size > max_chars {
            groups.push(current);
            current = Vec::new();
            current_len = 0;
        }
        current.push(unit);
        current_len += unit.char_len + unit.list_line_char_len;
    }

    if !current.is_empty() {
        groups.push(current);
    }
    groups
}

fn render_part(
    document: &ExportDocument,
    part_number: usize,
    part_count: usize,
    units: &[&Unit],
) -> String {
    let mut out = String::new();
    out.push_str(&render_header(
        document,
        &part_number.to_string(),
        &part_count.to_string(),
        units.iter().map(|u| u.label.as_str()),
    ));
    if part_number == 1 {
        out.push_str(&document.preamble);
    } else if document.format == OutputFormat::Markdown {
        out.push('\n');
    }
    for unit in units {
        out.push_str(&unit.text);
    }
    let trimmed = out.trim_end();
    let mut result = trimmed.to_string();
    result.push('\n');
    result
}

fn render_header<'a>(
    document: &ExportDocument,
    part_number: &str,
    part_count: &str,
    labels: impl IntoIterator<Item = &'a str>,
) -> String {
    let mut out = String::new();
    match document.format {
        OutputFormat::Markdown => {
            out.push_str(&format!(
                "{} (Part {part_number}/{part_count})\n\n",
                document.title
            ));
            out.push_str(&format!(
                "> This is part {part_number} of {part_count}. The project was split into several files because of its size.\n"
            ));
            out.push_str(&format!(
                "> Read all {part_count} parts before answering.\n\n"
            ));
            out.push_str("Files in this part:\n\n");
        }
        OutputFormat::PlainText => {
            out.push_str(&format!(
                "{} (PART {part_number}/{part_count})\n",
                document.title
            ));
            out.push_str(&format!(
                "NOTE: This is part {part_number} of {part_count}. The project was split into several files because of its size.\n"
            ));
            out.push_str(&format!(
                "NOTE: Read all {part_count} parts before answering.\n"
            ));
            out.push_str("FILES IN THIS PART:\n");
        }
    }

    for label in labels {
        out.push_str("- ");
        out.push_str(label);
        out.push('\n');
    }
    out
}

fn header_length<S: AsRef<str>>(
    document: &ExportDocument,
    labels: impl IntoIterator<Item = S>,
) -> usize {
    let collected: Vec<S> = labels.into_iter().collect();
    render_header(
        document,
        PLACEHOLDER_NUMBER,
        PLACEHOLDER_NUMBER,
        collected.iter().map(|s| s.as_ref()),
    )
    .chars()
    .count()
}

pub fn split_content(content: &str, max_characters: usize) -> Vec<String> {
    let max_chars = max_characters.max(1);
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut current_len = 0usize;

    let flush = |chunks: &mut Vec<String>, current: &mut String, current_len: &mut usize| {
        if current.is_empty() {
            return;
        }
        if current.ends_with('\n') {
            current.pop();
        }
        chunks.push(std::mem::take(current));
        *current_len = 0;
    };

    for line in content.split('\n') {
        let line_len = line.chars().count() + 1;
        if line_len > max_chars {
            flush(&mut chunks, &mut current, &mut current_len);
            chunks.extend(split_long_line(line, max_chars));
            continue;
        }

        if current_len + line_len > max_chars {
            flush(&mut chunks, &mut current, &mut current_len);
        }

        current.push_str(line);
        current.push('\n');
        current_len += line_len;
    }

    flush(&mut chunks, &mut current, &mut current_len);
    chunks
}

fn split_long_line(line: &str, max_chars: usize) -> Vec<String> {
    let mut result = Vec::new();
    let mut current = String::new();
    let mut count = 0usize;

    for ch in line.chars() {
        if count + 1 > max_chars {
            result.push(std::mem::take(&mut current));
            count = 0;
        }
        current.push(ch);
        count += 1;
    }

    if !current.is_empty() {
        result.push(current);
    }
    result
}
