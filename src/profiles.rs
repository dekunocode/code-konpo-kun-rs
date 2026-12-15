use std::path::Path;
use std::sync::LazyLock;

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};

use crate::models::ProjectKind;

struct ProfileSpec {
    kind: ProjectKind,
    detection_patterns: &'static [&'static str],
    include_patterns: &'static [&'static str],
}

struct CompiledProfile {
    kind: ProjectKind,
    detect_set: GlobSet,
    include_set: GlobSet,
}

const PROFILE_SPECS: &[ProfileSpec] = &[
    ProfileSpec {
        kind: ProjectKind::CSHARP,
        detection_patterns: &["*.csproj", "*.sln", "*.slnx"],
        include_patterns: &[
            "**/*.cs",
            "**/*.xaml",
            "**/*.csproj",
            "**/*.sln",
            "**/*.slnx",
            "**/*.props",
            "**/*.targets",
            "**/*.json",
            "**/*.xml",
            "**/*.config",
            "**/*.resx",
            "**/.editorconfig",
            "**/global.json",
            "**/NuGet.config",
            "**/*.md",
            "**/LICENSE*",
        ],
    },
    ProfileSpec {
        kind: ProjectKind::VISUAL_BASIC,
        detection_patterns: &["*.vbproj"],
        include_patterns: &[
            "**/*.vb",
            "**/*.vbproj",
            "**/*.xaml",
            "**/*.config",
            "**/*.json",
            "**/*.xml",
            "**/*.resx",
            "**/*.settings",
            "**/*.myapp",
            "**/README.md",
            "**/LICENSE*",
        ],
    },
    ProfileSpec {
        kind: ProjectKind::VISUAL_BASIC_6,
        detection_patterns: &["*.vbp", "*.vbg"],
        include_patterns: &[
            "**/*.vbp",
            "**/*.vbg",
            "**/*.frm",
            "**/*.bas",
            "**/*.cls",
            "**/*.ctl",
            "**/*.dsr",
            "**/*.pag",
            "**/*.dob",
            "**/README.md",
            "**/LICENSE*",
        ],
    },
    ProfileSpec {
        kind: ProjectKind::PYTHON,
        detection_patterns: &["pyproject.toml", "requirements.txt", "setup.py", "Pipfile"],
        include_patterns: &[
            "**/*.py",
            "**/*.pyi",
            "**/pyproject.toml",
            "**/uv.lock",
            "**/requirements*.txt",
            "**/setup.py",
            "**/setup.cfg",
            "**/Pipfile",
            "**/Pipfile.lock",
            "**/poetry.lock",
            "**/*.toml",
            "**/*.yaml",
            "**/*.yml",
            "**/*.json",
            "**/*.ini",
            "**/*.cfg",
            "**/README.md",
            "**/LICENSE*",
        ],
    },
    ProfileSpec {
        kind: ProjectKind::JAVA,
        detection_patterns: &[
            "pom.xml",
            "build.gradle",
            "build.gradle.kts",
            "settings.gradle",
            "settings.gradle.kts",
        ],
        include_patterns: &[
            "**/*.java",
            "**/pom.xml",
            "**/*.gradle",
            "**/*.gradle.kts",
            "**/gradle.properties",
            "**/gradle-wrapper.properties",
            "**/*.properties",
            "**/*.xml",
            "**/*.yaml",
            "**/*.yml",
            "**/*.json",
            "**/README.md",
            "**/LICENSE*",
        ],
    },
    ProfileSpec {
        kind: ProjectKind::GO,
        detection_patterns: &["go.mod", "go.work"],
        include_patterns: &[
            "**/*.go",
            "**/go.mod",
            "**/go.work",
            "**/Makefile",
            "**/*.toml",
            "**/*.yaml",
            "**/*.yml",
            "**/*.json",
            "**/README.md",
            "**/LICENSE*",
        ],
    },
    ProfileSpec {
        kind: ProjectKind::CPP,
        detection_patterns: &["CMakeLists.txt", "*.vcxproj", "meson.build"],
        include_patterns: &[
            "**/*.c",
            "**/*.h",
            "**/*.cpp",
            "**/*.cc",
            "**/*.cxx",
            "**/*.hpp",
            "**/*.hh",
            "**/*.hxx",
            "**/*.inl",
            "**/*.ipp",
            "**/CMakeLists.txt",
            "**/*.cmake",
            "**/CMakePresets.json",
            "**/*.vcxproj",
            "**/*.vcxproj.filters",
            "**/*.props",
            "**/*.sln",
            "**/*.slnx",
            "**/meson.build",
            "**/Makefile",
            "**/*.mk",
            "**/vcpkg.json",
            "**/conanfile.txt",
            "**/.clang-format",
            "**/.editorconfig",
            "**/README.md",
            "**/LICENSE*",
        ],
    },
];

fn build_globset(patterns: &[&str], prefix_globstar: bool) -> GlobSet {
    let mut builder = GlobSetBuilder::new();
    for &pat in patterns {
        let full = if prefix_globstar {
            format!("**/{pat}")
        } else {
            pat.to_string()
        };
        if let Ok(glob) = GlobBuilder::new(&full)
            .case_insensitive(true)
            .literal_separator(false)
            .build()
        {
            builder.add(glob);
        }
    }
    builder.build().expect("static profile globs must compile")
}

static PROFILES: LazyLock<Vec<CompiledProfile>> = LazyLock::new(|| {
    PROFILE_SPECS
        .iter()
        .map(|spec| CompiledProfile {
            kind: spec.kind,
            detect_set: build_globset(spec.detection_patterns, true),
            include_set: build_globset(spec.include_patterns, false),
        })
        .collect()
});

pub fn detect_project_kind<'a>(relative_paths: impl IntoIterator<Item = &'a str>) -> ProjectKind {
    let normalized: Vec<String> = relative_paths
        .into_iter()
        .map(|p| p.replace('\\', "/"))
        .collect();
    let mut kind = ProjectKind::NONE;
    for profile in PROFILES.iter() {
        if normalized.iter().any(|p| profile.detect_set.is_match(p)) {
            kind |= profile.kind;
        }
    }
    kind
}

pub fn is_included(relative_path: &str, detected_kind: ProjectKind) -> bool {
    let normalized = relative_path.replace('\\', "/");
    if detected_kind == ProjectKind::NONE {
        PROFILES.iter().any(|p| p.include_set.is_match(&normalized))
    } else {
        PROFILES
            .iter()
            .filter(|p| detected_kind.has_flag(p.kind))
            .any(|p| p.include_set.is_match(&normalized))
    }
}

pub fn get_fence_language(path: &str) -> &'static str {
    let normalized = path.replace('\\', "/");
    let p = Path::new(&normalized);
    if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
        match name.to_ascii_lowercase().as_str() {
            "cmakelists.txt" => return "cmake",
            "makefile" => return "makefile",
            _ => {}
        }
    }

    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();

    match ext.as_str() {
        "cs" => "csharp",
        "vb" => "vbnet",
        "frm" | "bas" | "cls" | "ctl" | "dsr" | "pag" | "dob" => "vb6",
        "py" | "pyi" => "python",
        "java" => "java",
        "gradle" => "groovy",
        "kts" => "kotlin",
        "properties" => "properties",
        "go" => "go",
        "c" | "h" => "c",
        "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" | "inl" | "ipp" => "cpp",
        "cmake" => "cmake",
        "mk" => "makefile",
        "xaml" | "csproj" | "vbproj" | "vcxproj" | "filters" | "xml" | "config" | "props"
        | "targets" | "resx" => "xml",
        "json" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "ini" | "cfg" | "vbp" | "vbg" => "ini",
        "md" => "markdown",
        _ => "",
    }
}
