use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use code_konpo_kun::exporter::{build_export_document, estimate_tokens, max_characters_for_tokens};
use code_konpo_kun::filter::FileFilter;
use code_konpo_kun::models::{
    AppSettings, OutputFormat, ProjectFile, ProjectKind, SecretFinding, SecretHandling,
};
use code_konpo_kun::profiles::{detect_project_kind, get_fence_language, is_included};
use code_konpo_kun::safe_io::save_output_parts;
use code_konpo_kun::scanner::scan_projects;
use code_konpo_kun::secrets::{is_sensitive_file_name, mask_secrets, scan_secrets};
use code_konpo_kun::splitter::{get_part_path, split_content, split_document};
use code_konpo_kun::tree::{TreeModel, TriState, build_tree_text};

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        static COUNTER: AtomicBool = AtomicBool::new(false);
        let _ = COUNTER.load(Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "code-konpo-test-{prefix}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn create_file(
    relative_path: &str,
    content: &str,
    findings: Vec<SecretFinding>,
    project_name: &str,
) -> ProjectFile {
    let line_count = if content.is_empty() {
        0
    } else {
        content.bytes().filter(|&b| b == b'\n').count() + 1
    };
    ProjectFile {
        project_name: project_name.to_string(),
        full_path: PathBuf::from(relative_path),
        relative_path: relative_path.to_string(),
        content: content.to_string(),
        size: content.len() as u64,
        line_count,
        secret_findings: findings,
        is_selected: true,
    }
}

#[test]
fn profile_catalog_detects_mixed_project_and_fence_languages() {
    let kind = detect_project_kind(["App/App.csproj", "tools/pyproject.toml"]);
    assert!(kind.has_flag(ProjectKind::CSHARP));
    assert!(kind.has_flag(ProjectKind::PYTHON));
    assert_eq!(get_fence_language("Program.cs"), "csharp");
    assert_eq!(get_fence_language("script.py"), "python");
    assert_eq!(kind.format_detection(true), "混在 (C# + Python)");
}

#[test]
fn profile_catalog_detects_java_go_and_cpp() {
    let cases = [
        ("pom.xml", ProjectKind::JAVA),
        ("app/build.gradle.kts", ProjectKind::JAVA),
        ("go.mod", ProjectKind::GO),
        ("CMakeLists.txt", ProjectKind::CPP),
        ("Engine/Engine.vcxproj", ProjectKind::CPP),
    ];
    for (marker, expected) in cases {
        assert_eq!(detect_project_kind([marker]), expected, "marker: {marker}");
    }
}

#[test]
fn profile_catalog_includes_only_detected_language_sources() {
    assert!(is_included("src/main/java/App.java", ProjectKind::JAVA));
    assert!(is_included("cmd/server/main.go", ProjectKind::GO));
    assert!(is_included("src/engine.cpp", ProjectKind::CPP));
    assert!(is_included("include/engine.h", ProjectKind::CPP));
    assert!(!is_included("go.sum", ProjectKind::GO));
    assert!(!is_included("main.go", ProjectKind::JAVA));
}

#[test]
fn profile_catalog_returns_fence_language() {
    let cases = [
        ("App.java", "java"),
        ("build.gradle", "groovy"),
        ("main.go", "go"),
        ("util.c", "c"),
        ("util.h", "c"),
        ("engine.cpp", "cpp"),
        ("engine.hpp", "cpp"),
        ("CMakeLists.txt", "cmake"),
        ("sub/Makefile", "makefile"),
        ("Engine.vcxproj", "xml"),
        ("notes.txt", ""),
    ];
    for (path, expected) in cases {
        assert_eq!(get_fence_language(path), expected, "path: {path}");
    }
}

#[test]
fn file_filter_excludes_java_go_cpp_build_outputs() {
    let filter = FileFilter::from_settings(&AppSettings::default());
    let paths = [
        "target/classes/App.class",
        ".gradle/8.0/file.lock",
        "vendor/github.com/pkg/errors/errors.go",
        "x64/Debug/Engine.obj",
        "Engine/Release/Engine.pdb",
        "cmake-build-debug/CMakeCache.txt",
    ];
    for path in paths {
        assert!(filter.is_excluded(path), "should exclude: {path}");
    }
}

#[test]
fn markdown_exporter_removes_comments_for_java_and_cpp() {
    let content = "String url = \"https://example.com\"; // remove me\n/* block */\nchar c = '/';\nint x = 1;";
    let settings = AppSettings {
        remove_comments: true,
        ..Default::default()
    };
    let cancel = AtomicBool::new(false);

    for path in ["App.java", "engine.cpp", "util.h"] {
        let f = create_file(path, content, Vec::new(), "Sample");
        let doc = build_export_document(&["Sample".into()], &[&f], &settings, &cancel).unwrap();
        let result = doc.to_text();
        assert!(result.contains("https://example.com"));
        assert!(result.contains("char c = '/';"));
        assert!(result.contains("int x = 1;"));
        assert!(!result.contains("remove me"));
        assert!(!result.contains("block"));
    }
}

#[test]
fn markdown_exporter_removes_go_comments_and_keeps_raw_strings() {
    let content = "var pattern = `// not a comment \"quoted`\nvar url = \"https://example.com\" // remove me\n/* block */\nvar x = 1";
    let settings = AppSettings {
        remove_comments: true,
        ..Default::default()
    };
    let f = create_file("main.go", content, Vec::new(), "Sample");
    let cancel = AtomicBool::new(false);
    let doc = build_export_document(&["Sample".into()], &[&f], &settings, &cancel).unwrap();
    let result = doc.to_text();

    assert!(result.contains("```go"));
    assert!(result.contains("`// not a comment \"quoted`"));
    assert!(result.contains("https://example.com"));
    assert!(result.contains("var x = 1"));
    assert!(!result.contains("remove me"));
    assert!(!result.contains("block"));
}

#[test]
fn secret_scanner_masks_detected_token_and_ignores_placeholder() {
    let token = "ghp_1234567890abcdefghijklmnopqrstuvwxyz";
    let content = format!("token={token}\napi_key=your_example_key");
    let findings = scan_secrets(&content);
    let masked = mask_secrets(&content, &findings);

    assert!(!findings.is_empty());
    assert!(!masked.contains(token));
    assert!(masked.contains("***MASKED***"));
    assert!(masked.contains("your_example_key"));
}

#[test]
fn tree_builder_creates_stable_directory_tree() {
    let f1 = create_file("Models/User.cs", "class User {}", Vec::new(), "Sample");
    let f2 = create_file("README.md", "readme", Vec::new(), "Sample");
    let text = build_tree_text("Sample", &[&f1, &f2]);

    assert!(text.contains("Sample/"));
    assert!(text.contains("Models/"));
    assert!(text.contains("User.cs"));
    assert!(text.contains("README.md"));
}

#[test]
fn markdown_exporter_uses_fence_and_masks_secrets() {
    let content = "password=very-secret-password";
    let f = create_file("appsettings.json", content, scan_secrets(content), "Sample");
    let settings = AppSettings {
        secret_handling: SecretHandling::Mask,
        ..Default::default()
    };
    let cancel = AtomicBool::new(false);
    let doc = build_export_document(&["Sample".into()], &[&f], &settings, &cancel).unwrap();
    let result = doc.to_text();

    assert!(result.contains("## File: appsettings.json"));
    assert!(result.contains("```json"));
    assert!(result.contains("***MASKED***"));
    assert!(!result.contains("very-secret-password"));
}

#[test]
fn tree_builder_with_multiple_projects_creates_project_subfolders() {
    let f1 = create_file("src/App.cs", "class App {}", Vec::new(), "ProjectA");
    let f2 = create_file("src/main.py", "print('hello')", Vec::new(), "ProjectB");
    let files = vec![f1.clone(), f2.clone()];

    let model = TreeModel::build(Some("Workspace"), &files, SecretHandling::Include, None);
    assert_eq!(model.roots[0].name, "Workspace");
    assert_eq!(model.roots[0].children.len(), 2);
    assert!(model.roots[0].children.iter().any(|c| c.is_dir && c.name == "ProjectA"));
    assert!(model.roots[0].children.iter().any(|c| c.is_dir && c.name == "ProjectB"));

    let text = build_tree_text("Workspace", &[&f1, &f2]);
    assert!(text.contains("ProjectA/"));
    assert!(text.contains("ProjectB/"));
}

#[test]
fn markdown_exporter_removes_comments_when_enabled() {
    let content = "var url = \"https://example.com\"; // remove me\n/* block */\nvar x = 1;";
    let settings = AppSettings {
        remove_comments: true,
        ..Default::default()
    };
    let f = create_file("Program.cs", content, Vec::new(), "Sample");
    let doc = build_export_document(&["Sample".into()], &[&f], &settings, &AtomicBool::new(false))
        .unwrap();
    let result = doc.to_text();

    assert!(result.contains("https://example.com"));
    assert!(!result.contains("remove me"));
    assert!(!result.contains("block"));
}

#[test]
fn project_scanner_excludes_build_artifacts_and_detects_csharp() {
    let tmp = TempDir::new("cs");
    fs::create_dir_all(tmp.path.join("src")).unwrap();
    fs::create_dir_all(tmp.path.join("bin")).unwrap();
    fs::write(tmp.path.join("Sample.csproj"), "<Project/>").unwrap();
    fs::write(tmp.path.join("src/Program.cs"), "class Program { }").unwrap();
    fs::write(tmp.path.join("bin/Generated.cs"), "class Generated { }").unwrap();

    let result = scan_projects(
        std::slice::from_ref(&tmp.path),
        &AppSettings::default(),
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();

    assert_eq!(result.project_kind, ProjectKind::CSHARP);
    assert!(result.files.iter().any(|f| f.relative_path == "Sample.csproj"));
    assert!(result.files.iter().any(|f| f.relative_path == "src/Program.cs"));
    assert!(!result.files.iter().any(|f| f.relative_path.contains("Generated.cs")));
    assert!(result.excluded_file_count >= 1);
}

#[test]
fn file_filter_allows_winforms_designer_files_by_default_and_respects_additional_excludes() {
    let default_filter = FileFilter::from_settings(&AppSettings::default());
    assert!(!default_filter.is_excluded("Form1.Designer.cs"));
    assert!(!default_filter.is_excluded("Forms/Form1.Designer.cs"));
    assert!(!default_filter.is_excluded("Form1.designer.cs"));
    assert!(!default_filter.is_excluded("Form1.Designer.vb"));
    assert!(!default_filter.is_excluded("Forms/Form1.Designer.vb"));

    assert!(default_filter.is_excluded("MainWindow.g.cs"));
    assert!(default_filter.is_excluded("MainWindow.g.i.cs"));
    assert!(default_filter.is_excluded("MainWindow.g.vb"));
    assert!(default_filter.is_excluded("MainWindow.g.i.vb"));

    let custom = AppSettings {
        additional_excludes: vec!["**/*.Designer.cs".to_string()],
        ..Default::default()
    };
    let custom_filter = FileFilter::from_settings(&custom);
    assert!(custom_filter.is_excluded("Form1.Designer.cs"));
}

#[test]
fn project_scanner_includes_winforms_designer_files_for_csharp_and_visual_basic() {
    let tmp = TempDir::new("winforms");
    fs::create_dir_all(tmp.path.join("Forms")).unwrap();
    fs::create_dir_all(tmp.path.join("obj/Debug")).unwrap();
    fs::write(tmp.path.join("WinFormsApp.csproj"), "<Project/>").unwrap();
    fs::write(tmp.path.join("WinFormsVbApp.vbproj"), "<Project/>").unwrap();
    fs::write(tmp.path.join("Forms/Form1.cs"), "partial class Form1 { }").unwrap();
    fs::write(
        tmp.path.join("Forms/Form1.Designer.cs"),
        "partial class Form1 { void InitializeComponent() {} }",
    )
    .unwrap();
    fs::write(
        tmp.path.join("Forms/Form2.vb"),
        "Partial Class Form2\nEnd Class",
    )
    .unwrap();
    fs::write(
        tmp.path.join("Forms/Form2.Designer.vb"),
        "Partial Class Form2\n    Sub InitializeComponent()\n    End Sub\nEnd Class",
    )
    .unwrap();
    fs::write(tmp.path.join("obj/Debug/Form1.g.cs"), "class Generated { }").unwrap();

    let result = scan_projects(
        std::slice::from_ref(&tmp.path),
        &AppSettings::default(),
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();

    assert!(result.files.iter().any(|f| f.relative_path == "Forms/Form1.cs"));
    assert!(
        result
            .files
            .iter()
            .any(|f| f.relative_path == "Forms/Form1.Designer.cs"
                && f.content.contains("InitializeComponent"))
    );
    assert!(result.files.iter().any(|f| f.relative_path == "Forms/Form2.vb"));
    assert!(
        result
            .files
            .iter()
            .any(|f| f.relative_path == "Forms/Form2.Designer.vb"
                && f.content.contains("InitializeComponent"))
    );
    assert!(
        !result
            .files
            .iter()
            .any(|f| f.relative_path.to_ascii_lowercase().ends_with(".g.cs"))
    );
}

#[test]
fn profile_catalog_detects_visual_basic_6() {
    assert_eq!(detect_project_kind(["Project1.vbp"]), ProjectKind::VISUAL_BASIC_6);
    assert_eq!(detect_project_kind(["Group/Group1.vbg"]), ProjectKind::VISUAL_BASIC_6);
}

#[test]
fn profile_catalog_includes_visual_basic_6_sources() {
    let cases = [
        ("Project1.vbp", true),
        ("Forms/Form1.frm", true),
        ("Modules/Module1.bas", true),
        ("Classes/Class1.cls", true),
        ("Controls/UserControl1.ctl", true),
        ("Forms/Form1.frx", false),
        ("Project1.vbw", false),
        ("Program.cs", false),
    ];
    for (path, expected) in cases {
        assert_eq!(
            is_included(path, ProjectKind::VISUAL_BASIC_6),
            expected,
            "path: {path}"
        );
    }
}

#[test]
fn profile_catalog_returns_visual_basic_fence_language() {
    assert_eq!(get_fence_language("Form1.frm"), "vb6");
    assert_eq!(get_fence_language("Module1.bas"), "vb6");
    assert_eq!(get_fence_language("Class1.cls"), "vb6");
    assert_eq!(get_fence_language("Project1.vbp"), "ini");
    assert_eq!(get_fence_language("Module1.vb"), "vbnet");
}

#[test]
fn markdown_exporter_removes_visual_basic_comments() {
    let content = "Dim s As String ' remove quote\n\
        s = \"It's \"\"quoted\"\" text\" ' remove tail\n\
        Rem remove rem line\n\
            REM remove indented rem\n\
        x = 1: Rem remove after colon\n\
        RemoveItem 1\n\
        y = 2";
    let settings = AppSettings {
        remove_comments: true,
        ..Default::default()
    };
    let cancel = AtomicBool::new(false);
    for path in ["Module1.bas", "Form1.frm", "Module1.vb"] {
        let f = create_file(path, content, Vec::new(), "Sample");
        let doc = build_export_document(&["Sample".into()], &[&f], &settings, &cancel).unwrap();
        let result = doc.to_text();

        assert!(result.contains("Dim s As String"));
        assert!(result.contains("s = \"It's \"\"quoted\"\" text\""));
        assert!(result.contains("x = 1:"));
        assert!(result.contains("RemoveItem 1"));
        assert!(result.contains("y = 2"));
        assert!(!result.contains("remove"));
    }
}

#[test]
fn project_scanner_reads_shift_jis_visual_basic_6_project() {
    let tmp = TempDir::new("vb6");
    let encode_sjis = |s: &str| encoding_rs::SHIFT_JIS.encode(s).0.into_owned();

    fs::write(
        tmp.path.join("Project1.vbp"),
        encode_sjis("Type=Exe\r\nForm=Form1.frm\r\nModule=Module1; Module1.bas\r\n"),
    )
    .unwrap();
    fs::write(
        tmp.path.join("Form1.frm"),
        encode_sjis(
            "VERSION 5.00\r\nBegin VB.Form Form1\r\n   Caption = \"日本語のフォーム\"\r\nEnd\r\nAttribute VB_Name = \"Form1\"\r\n",
        ),
    )
    .unwrap();
    fs::write(
        tmp.path.join("Module1.bas"),
        encode_sjis("Attribute VB_Name = \"Module1\"\r\n' 日本語のコメント\r\n"),
    )
    .unwrap();
    fs::write(tmp.path.join("Form1.frx"), [0x00, 0x01, 0x02]).unwrap();
    fs::write(
        tmp.path.join("Project1.vbw"),
        b"Form1 = 0, 0, 0, 0, C\r\n",
    )
    .unwrap();

    let result = scan_projects(
        std::slice::from_ref(&tmp.path),
        &AppSettings::default(),
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();

    assert_eq!(result.project_kind, ProjectKind::VISUAL_BASIC_6);
    assert!(result.files.iter().any(|f| f.relative_path == "Project1.vbp"));
    assert!(
        result
            .files
            .iter()
            .any(|f| f.relative_path == "Form1.frm" && f.content.contains("日本語のフォーム"))
    );
    assert!(
        result
            .files
            .iter()
            .any(|f| f.relative_path == "Module1.bas" && f.content.contains("日本語のコメント"))
    );
    assert!(!result.files.iter().any(|f| f.relative_path == "Form1.frx"));
    assert!(!result.files.iter().any(|f| f.relative_path == "Project1.vbw"));
}

#[test]
fn project_scanner_scans_multiple_projects_and_combines_kinds() {
    let tmp1 = TempDir::new("multi1");
    let tmp2 = TempDir::new("multi2");
    fs::write(tmp1.path.join("App.csproj"), "<Project/>").unwrap();
    fs::write(tmp1.path.join("Program.cs"), "class Program { }").unwrap();
    fs::write(tmp2.path.join("pyproject.toml"), "[tool.poetry]").unwrap();
    fs::write(tmp2.path.join("main.py"), "print('hello')").unwrap();

    let result = scan_projects(
        &[tmp1.path.clone(), tmp2.path.clone()],
        &AppSettings::default(),
        &AtomicBool::new(false),
        |_| {},
    )
    .unwrap();

    assert!(result.project_kind.has_flag(ProjectKind::CSHARP));
    assert!(result.project_kind.has_flag(ProjectKind::PYTHON));
    assert_eq!(result.files.len(), 4);
    let name1 = tmp1.path.file_name().unwrap().to_str().unwrap();
    let name2 = tmp2.path.file_name().unwrap().to_str().unwrap();
    assert!(
        result
            .files
            .iter()
            .any(|f| f.project_name == name1 && f.relative_path == "Program.cs")
    );
    assert!(
        result
            .files
            .iter()
            .any(|f| f.project_name == name2 && f.relative_path == "main.py")
    );
}

#[test]
fn exporter_matches_document_text_for_markdown_and_plaintext() {
    let f1 = create_file("A.cs", "class A {}", Vec::new(), "Sample");
    let f2 = create_file("B.cs", "class B {}", Vec::new(), "Sample");
    let cancel = AtomicBool::new(false);
    for format in [OutputFormat::Markdown, OutputFormat::PlainText] {
        let settings = AppSettings {
            output_format: format,
            ..Default::default()
        };
        let doc = build_export_document(&["Sample".into()], &[&f1, &f2], &settings, &cancel).unwrap();
        assert_eq!(doc.blocks.len(), 2);
        assert!(!doc.to_text().is_empty());
    }
}

#[test]
fn output_splitter_returns_single_part_when_within_limit() {
    let f1 = create_file("A.cs", "class A {}", Vec::new(), "Sample");
    let doc = build_export_document(
        &["Sample".into()],
        &[&f1],
        &AppSettings::default(),
        &AtomicBool::new(false),
    )
    .unwrap();
    let parts = split_document(&doc, 350_000);
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0], doc.to_text());
}

#[test]
fn output_splitter_splits_at_file_boundaries_within_limit() {
    const LIMIT: usize = 4 * 1024;
    let files: Vec<ProjectFile> = (0..12)
        .map(|i| {
            let body = (0..40)
                .map(|n| format!("// 日本語のコメント {i}-{n}"))
                .collect::<Vec<_>>()
                .join("\n");
            create_file(&format!("src/File{i:02}.cs"), &body, Vec::new(), "Sample")
        })
        .collect();
    let file_refs: Vec<&ProjectFile> = files.iter().collect();

    for format in [OutputFormat::Markdown, OutputFormat::PlainText] {
        let settings = AppSettings {
            output_format: format,
            ..Default::default()
        };
        let doc = build_export_document(
            &["Sample".into()],
            &file_refs,
            &settings,
            &AtomicBool::new(false),
        )
        .unwrap();
        let parts = split_document(&doc, LIMIT);

        assert!(parts.len() > 1);
        assert!(parts.iter().all(|p| p.chars().count() <= LIMIT));

        let file_header = match format {
            OutputFormat::Markdown => "## File: ",
            OutputFormat::PlainText => "FILE: ",
        };
        let tree_header = match format {
            OutputFormat::Markdown => "## Directory Tree",
            OutputFormat::PlainText => "File00.cs",
        };
        assert!(parts[0].contains(tree_header));
        for (i, part) in parts.iter().enumerate() {
            assert!(part.contains(&format!("{}/{}", i + 1, parts.len())));
        }

        for file in &files {
            let header = format!("{file_header}{}\n", file.relative_path);
            let total: usize = parts.iter().map(|p| p.matches(&header).count()).sum();
            assert_eq!(total, 1, "file {} should appear once", file.relative_path);
        }
        assert!(!parts.last().unwrap().contains("## Directory Tree"));
    }
}

#[test]
fn output_splitter_splits_large_file_by_lines_and_keeps_all_content() {
    const LIMIT: usize = 4 * 1024;
    let lines: Vec<String> = (0..2000)
        .map(|n| format!("var line{n} = \"値{n}\";"))
        .collect();
    let content = lines.join("\n");
    let f = create_file("Big.cs", &content, Vec::new(), "Sample");
    let doc = build_export_document(
        &["Sample".into()],
        &[&f],
        &AppSettings::default(),
        &AtomicBool::new(false),
    )
    .unwrap();
    let parts = split_document(&doc, LIMIT);

    assert!(parts.len() > 2);
    assert!(parts.iter().all(|p| p.chars().count() <= LIMIT));
    assert!(parts[0].contains("## File: Big.cs (part 1/"));
    let joined = parts.concat();
    for line in &lines {
        assert!(joined.contains(&format!("{line}\n")));
    }
}

#[test]
fn output_splitter_split_content_handles_very_long_line() {
    let line = "あ".repeat(3000);
    let chunks = split_content(&line, 1024);
    assert!(chunks.len() > 1);
    assert!(chunks.iter().all(|c| c.chars().count() <= 1024));
    assert_eq!(chunks.concat(), line);
}

#[test]
fn output_splitter_get_part_path_adds_part_numbers() {
    let base = Path::new("out").join("project-context.md");
    assert_eq!(
        get_part_path(&base, 1, 3),
        Path::new("out").join("project-context_part01of03.md")
    );
    assert_eq!(
        get_part_path(&base, 7, 120),
        Path::new("out").join("project-context_part007of120.md")
    );
}

#[test]
fn token_estimator_max_characters_stays_within_token_limit() {
    let chars = max_characters_for_tokens(100_000);
    assert_eq!(chars, 350_000);
    assert!(estimate_tokens(chars) <= 100_000);
}

#[test]
fn settings_deserializes_existing_csharp_json_and_roundtrips() {
    let legacy_json = r#"{
  "LastOpenedFolders": [
    "C:\\Users\\makab\\OneDrive\\ドキュメント\\Program\\cSherp\\Project2Prompt"
  ],
  "OutputFolder": "",
  "OutputFormat": 0,
  "SecretHandling": 1,
  "IncludeDirectoryTree": true,
  "IncludeFileInfo": true,
  "RemoveComments": false,
  "TrimTrailingWhitespace": true,
  "NormalizeBlankLines": false,
  "RemoveRegions": false,
  "AddLineNumbers": false,
  "AdditionalExcludes": []
}"#;

    let parsed: AppSettings = serde_json::from_str(legacy_json).unwrap();
    assert_eq!(parsed.output_format, OutputFormat::Markdown);
    assert_eq!(parsed.secret_handling, SecretHandling::Mask);
    assert!(!parsed.split_output);
    assert_eq!(parsed.split_tokens, 100_000);
    assert!(parsed.include_directory_tree);
    assert!(parsed.trim_trailing_whitespace);

    let reserialized = serde_json::to_string_pretty(&parsed).unwrap();
    assert!(reserialized.contains(r#""OutputFormat": 0"#));
    assert!(reserialized.contains(r#""SecretHandling": 1"#));
    assert!(reserialized.contains(r#""SplitTokens": 100000"#));
}

#[test]
fn tree_model_tristate_selection_propagates_up_and_down() {
    let mut files = vec![
        create_file("src/a.cs", "class A {}", Vec::new(), "App"),
        create_file("src/b.cs", "class B {}", Vec::new(), "App"),
        create_file("README.md", "# App", Vec::new(), "App"),
    ];

    let mut model = TreeModel::build(Some("App"), &files, SecretHandling::Mask, None);
    assert_eq!(model.roots[0].selection, TriState::Checked);

    // 1ファイル解除 → ルートと src が Indeterminate になる
    let a_key = model.roots[0]
        .children
        .iter()
        .find(|c| c.is_dir && c.name == "src")
        .unwrap()
        .children
        .iter()
        .find(|c| c.name == "a.cs")
        .unwrap()
        .key
        .clone();
    assert!(model.toggle_node(&a_key, &mut files));
    assert!(!files[0].is_selected);
    assert_eq!(model.roots[0].selection, TriState::Indeterminate);

    let src_dir = model.roots[0]
        .children
        .iter()
        .find(|c| c.is_dir && c.name == "src")
        .unwrap();
    assert_eq!(src_dir.selection, TriState::Indeterminate);

    // Indeterminate な親フォルダをクリック → 配下が全選択になる
    let src_key = src_dir.key.clone();
    assert!(model.toggle_node(&src_key, &mut files));
    assert!(files[0].is_selected);
    assert!(files[1].is_selected);
    assert_eq!(model.roots[0].selection, TriState::Checked);

    // Checked な親フォルダを再度クリック → 配下が全解除になりルートは Indeterminate
    assert!(model.toggle_node(&src_key, &mut files));
    assert!(!files[0].is_selected);
    assert!(!files[1].is_selected);
    assert!(files[2].is_selected);
    assert_eq!(model.roots[0].selection, TriState::Indeterminate);
}

#[test]
fn sensitive_file_detection_and_export_text_options_work() {
    assert!(is_sensitive_file_name(".env"));
    assert!(is_sensitive_file_name("config/.env.production"));
    assert!(is_sensitive_file_name("cert/site.pfx"));
    assert!(!is_sensitive_file_name("src/Program.cs"));

    let py = create_file(
        "app.py",
        "\"\"\"doc\"\"\"\n# comment\nx = \"# keep\"  \n\n\n\ny = 1",
        Vec::new(),
        "App",
    );
    let settings = AppSettings {
        remove_comments: true,
        trim_trailing_whitespace: true,
        normalize_blank_lines: true,
        add_line_numbers: true,
        include_directory_tree: false,
        include_file_info: false,
        ..Default::default()
    };
    let doc = build_export_document(&["App".into()], &[&py], &settings, &AtomicBool::new(false))
        .unwrap();
    let text = doc.to_text();
    assert!(text.contains("1 | \"\"\"doc\"\"\""));
    assert!(!text.contains("# comment"));
    assert!(text.contains("| x = \"# keep\""));
    assert!(text.contains("| y = 1"));
    assert!(!text.contains("\n\n\n"));
}

#[test]
fn output_splitter_respects_limit_even_when_remaining_budget_is_under_1024() {
    const LIMIT: usize = 4 * 1024;
    let long_dir = "very_long_segment_".repeat(52);
    let rel_path = format!("{long_dir}/LongFile.cs");
    let lines: Vec<String> = (0..120)
        .map(|n| format!("var item{n} = \"値{n}\";"))
        .collect();
    let content = lines.join("\n");
    let f = create_file(&rel_path, &content, Vec::new(), "Sample");
    let doc = build_export_document(
        &["Sample".into()],
        &[&f],
        &AppSettings::default(),
        &AtomicBool::new(false),
    )
    .unwrap();

    let parts = split_document(&doc, LIMIT);

    assert!(parts.len() > 2);
    for (idx, part) in parts.iter().enumerate() {
        let len = part.chars().count();
        assert!(
            len <= LIMIT,
            "part {} exceeded limit: {} > {}",
            idx + 1,
            len,
            LIMIT
        );
    }
    let joined = parts.concat();
    for line in &lines {
        assert!(joined.contains(&format!("{line}\n")));
    }
}

#[test]
fn safe_io_atomic_single_and_multipart_save_and_rollback() {
    let tmp = TempDir::new("safeio");

    // 1. 単一ファイル原子的上書き & .tmp 残留なし
    let single_path = tmp.path.join("single.md");
    fs::write(&single_path, "OLD SINGLE").unwrap();
    save_output_parts(&single_path, &["NEW SINGLE".to_string()]).unwrap();
    assert_eq!(fs::read_to_string(&single_path).unwrap(), "NEW SINGLE");

    // 2. 分割保存（全パート作成 & 一時ファイル残留なし）
    let multi_base = tmp.path.join("multi.md");
    save_output_parts(&multi_base, &["PART A".to_string(), "PART B".to_string()]).unwrap();
    let p1 = get_part_path(&multi_base, 1, 2);
    let p2 = get_part_path(&multi_base, 2, 2);
    assert_eq!(fs::read_to_string(&p1).unwrap(), "PART A");
    assert_eq!(fs::read_to_string(&p2).unwrap(), "PART B");

    // 3. ロールバック検証：part02 がディレクトリで失敗するとき part01 の旧内容が無傷で残る
    let rb_base = tmp.path.join("rollback.md");
    let rb_p1 = get_part_path(&rb_base, 1, 2);
    let rb_p2 = get_part_path(&rb_base, 2, 2);
    fs::write(&rb_p1, "OLD PART 1").unwrap();
    fs::create_dir(&rb_p2).unwrap();

    let err = save_output_parts(&rb_base, &["NEW PART 1".to_string(), "NEW PART 2".to_string()])
        .expect_err("saving over a directory must fail");
    assert!(
        err.kind() != std::io::ErrorKind::Other || !rb_p1.as_os_str().is_empty()
    );
    assert_eq!(fs::read_to_string(&rb_p1).unwrap(), "OLD PART 1");
    assert!(rb_p2.is_dir());

    // .tmp や .bak が残っていないこと
    for entry in fs::read_dir(&tmp.path).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().to_string();
        assert!(!name.ends_with(".tmp"), "leftover tmp: {name}");
        assert!(!name.ends_with(".bak"), "leftover bak: {name}");
    }
}


#[test]
fn secret_summary_counts_findings_per_category_in_order() {
    use code_konpo_kun::models::{ProjectFile, SecretFinding};
    use std::path::PathBuf;

    let file = ProjectFile {
        project_name: "demo".to_string(),
        full_path: PathBuf::from("demo/.env"),
        relative_path: ".env".to_string(),
        content: String::new(),
        size: 0,
        line_count: 1,
        secret_findings: vec![
            SecretFinding {
                start: 0,
                len: 10,
                description: "API Key".to_string(),
            },
            SecretFinding {
                start: 20,
                len: 10,
                description: "AWS Access Key".to_string(),
            },
            SecretFinding {
                start: 40,
                len: 10,
                description: "API Key".to_string(),
            },
        ],
        is_selected: true,
    };

    assert_eq!(file.secret_summary(), "API Key (2件)、AWS Access Key (1件)");
}

#[test]
fn project_scanner_sorts_files_by_project_and_relative_path() {
    let tmp = TempDir::new("scanner_sort");
    fs::create_dir_all(tmp.path.join("sub")).unwrap();
    fs::write(tmp.path.join("z_file.py"), "print('z')\n").unwrap();
    fs::write(tmp.path.join("a_file.py"), "print('a')\n").unwrap();
    fs::write(tmp.path.join("sub/b_file.py"), "print('b')\n").unwrap();

    let cancel = AtomicBool::new(false);
    let result = scan_projects(
        &[tmp.path.clone()],
        &AppSettings::default(),
        &cancel,
        |_| {},
    )
    .expect("scan should succeed");

    let rels: Vec<&str> = result
        .files
        .iter()
        .map(|f| f.relative_path.as_str())
        .collect();
    assert_eq!(rels, vec!["a_file.py", "sub/b_file.py", "z_file.py"]);
}

#[test]
fn normalize_folder_path_strips_trailing_slash_cross_platform() {
    use code_konpo_kun::scanner::{normalize_folder_path, path_identity_key};
    use std::path::Path;

    let tmp = TempDir::new("norm_path");
    let with_slash = format!("{}/", tmp.path.display());
    let norm = normalize_folder_path(Path::new(&with_slash));
    assert_eq!(norm, normalize_folder_path(&tmp.path));

    #[cfg(not(windows))]
    {
        let literal_backslash = Path::new(r"/tmp/folder_with_backslash\");
        assert_eq!(normalize_folder_path(literal_backslash), literal_backslash);
    }

    let a = path_identity_key(Path::new("/tmp/Demo"));
    let b = path_identity_key(Path::new("/tmp/demo"));
    if cfg!(any(windows, target_os = "macos")) {
        assert_eq!(a, b);
    } else {
        assert_ne!(a, b);
    }
}
