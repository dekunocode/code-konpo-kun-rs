use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use crate::models::SecretFinding;

const SENSITIVE_FILE_NAMES: &[&str] = &[".env", "secrets.json", "appsettings.production.json"];
const SENSITIVE_EXTENSIONS: &[&str] = &["pfx", "pem", "key", "p12"];

static GITHUB_TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?<secret>(?:ghp|gho|ghu|ghs|github_pat)_[A-Za-z0-9_]{20,})\b")
        .expect("valid GitHub token regex")
});

static AWS_ACCESS_KEY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?<secret>AKIA[0-9A-Z]{16})\b").expect("valid AWS access key regex")
});

static GENERIC_SECRET_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?im)(?:api[_-]?key|token|secret|password|passwd|pwd)\s*[:=]\s*['"]?(?<secret>[^'"\s,;]{8,})"#)
        .expect("valid generic secret regex")
});

static CONNECTION_STRING_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?im)(?:connectionstrings?[^\r\n:=]*|server|data source)\s*[:=]\s*['"]?(?<secret>[^'"\r\n]{12,})"#)
        .expect("valid connection string regex")
});

pub fn is_sensitive_file_name(relative_path: &str) -> bool {
    let normalized = relative_path.replace('\\', "/");
    let path = Path::new(&normalized);
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let lower_name = name.to_ascii_lowercase();
    if SENSITIVE_FILE_NAMES.iter().any(|&s| s == lower_name) || lower_name.starts_with(".env.") {
        return true;
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        let lower_ext = ext.to_ascii_lowercase();
        if SENSITIVE_EXTENSIONS.iter().any(|&e| e == lower_ext) {
            return true;
        }
    }
    false
}

fn looks_like_placeholder(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.contains("example")
        || lower.contains("your_")
        || lower.contains("changeme")
        || value.starts_with("${")
}

fn collect_matches(target: &mut Vec<SecretFinding>, re: &Regex, content: &str, description: &str) {
    for caps in re.captures_iter(content) {
        if let Some(m) = caps.name("secret")
            && !looks_like_placeholder(m.as_str())
        {
            target.push(SecretFinding {
                start: m.start(),
                len: m.end() - m.start(),
                description: description.to_string(),
            });
        }
    }
}

pub fn scan_secrets(content: &str) -> Vec<SecretFinding> {
    let mut findings = Vec::new();
    collect_matches(&mut findings, &GITHUB_TOKEN_RE, content, "GitHub Token");
    collect_matches(&mut findings, &AWS_ACCESS_KEY_RE, content, "AWS Access Key");
    collect_matches(
        &mut findings,
        &GENERIC_SECRET_RE,
        content,
        "API Key / Password",
    );
    collect_matches(
        &mut findings,
        &CONNECTION_STRING_RE,
        content,
        "Connection String",
    );

    findings.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| b.len.cmp(&a.len)));

    let mut non_overlapping: Vec<SecretFinding> = Vec::new();
    for finding in findings {
        let f_end = finding.start + finding.len;
        let overlaps = non_overlapping.iter().any(|existing| {
            let e_end = existing.start + existing.len;
            !(finding.start >= e_end || existing.start >= f_end)
        });
        if !overlaps {
            non_overlapping.push(finding);
        }
    }
    non_overlapping
}

pub fn mask_secrets(content: &str, findings: &[SecretFinding]) -> String {
    if findings.is_empty() {
        return content.to_string();
    }

    let mut sorted: Vec<&SecretFinding> = findings.iter().filter(|f| f.len > 0).collect();
    if sorted.is_empty() {
        return content.to_string();
    }
    sorted.sort_by_key(|a| std::cmp::Reverse(a.start));

    let mut result = content.to_string();
    for finding in sorted {
        let end = finding.start.saturating_add(finding.len);
        if end <= result.len()
            && result.is_char_boundary(finding.start)
            && result.is_char_boundary(end)
        {
            result.replace_range(finding.start..end, "***MASKED***");
        }
    }
    result
}
