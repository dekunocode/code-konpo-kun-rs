use globset::{GlobBuilder, GlobSet, GlobSetBuilder};

use crate::models::AppSettings;

pub const STANDARD_EXCLUDES: &[&str] = &[
    "**/bin/**",
    "**/obj/**",
    "**/.git/**",
    "**/.vs/**",
    "**/.idea/**",
    "**/node_modules/**",
    "**/packages/**",
    "**/dist/**",
    "**/build/**",
    "**/publish/**",
    "**/TestResults/**",
    "**/__pycache__/**",
    "**/.pytest_cache/**",
    "**/.mypy_cache/**",
    "**/.ruff_cache/**",
    "**/.venv/**",
    "**/venv/**",
    "**/env/**",
    "**/*.g.cs",
    "**/*.g.i.cs",
    "**/*.g.vb",
    "**/*.g.i.vb",
    "**/*.user",
    "**/*.suo",
    "**/target/**",
    "**/.gradle/**",
    "**/out/**",
    "**/vendor/**",
    "**/x64/**",
    "**/ARM64/**",
    "**/Debug/**",
    "**/Release/**",
    "**/cmake-build-*/**",
];

pub struct FileFilter {
    exclude_set: GlobSet,
}

impl FileFilter {
    pub fn from_settings(settings: &AppSettings) -> Self {
        let mut builder = GlobSetBuilder::new();
        for &pattern in STANDARD_EXCLUDES {
            if let Ok(glob) = GlobBuilder::new(pattern)
                .case_insensitive(true)
                .literal_separator(false)
                .build()
            {
                builder.add(glob);
            }
        }
        for pattern in &settings.additional_excludes {
            let trimmed = pattern.trim();
            if trimmed.is_empty() {
                continue;
            }
            let normalized = trimmed.replace('\\', "/");
            if let Ok(glob) = GlobBuilder::new(&normalized)
                .case_insensitive(true)
                .literal_separator(false)
                .build()
            {
                builder.add(glob);
            }
        }
        let exclude_set = builder.build().unwrap_or_else(|_| GlobSet::empty());
        Self { exclude_set }
    }

    pub fn is_excluded(&self, relative_path: &str) -> bool {
        let normalized = relative_path.replace('\\', "/");
        self.exclude_set.is_match(normalized)
    }
}
