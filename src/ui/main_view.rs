use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::assets::IconName as AssetIconName;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{InputEvent, InputState, NumberInput, Textarea, TextareaState};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::searchable_list::SearchableListItem;
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, IndexPath, Sizable as _, h_resizable,
    resizable_panel,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ClipboardItem, Context, DragMoveEvent, Entity, ExternalPaths, FocusHandle, Focusable,
    IntoElement, Render, ScrollHandle, SharedString, UniformListScrollHandle, Window, div, px,
    rgb, rgba, uniform_list,
};

use code_konpo_kun::exporter::{build_export_document, estimate_tokens, max_characters_for_tokens};
use code_konpo_kun::models::{
    AppSettings, ExportDocument, OutputFormat, ProjectFile, ProjectKind, ProjectStatistics,
    SecretHandling,
};
use code_konpo_kun::safe_io::save_output_parts;
use code_konpo_kun::scanner::{ScanError, normalize_folder_path, scan_projects};
use code_konpo_kun::settings::{MIN_SPLIT_TOKENS, load_settings, save_settings};
use code_konpo_kun::splitter::split_document;
use code_konpo_kun::tree::{FlatTreeRow, TreeModel, TriState};

use crate::Refresh;
use crate::win32::HwndHandle;

#[derive(Clone, PartialEq, Eq)]
struct SelectOption<T: Clone + PartialEq + 'static> {
    label: SharedString,
    value: T,
}

impl<T: Clone + PartialEq + 'static> SelectOption<T> {
    fn new(label: &'static str, value: T) -> Self {
        Self {
            label: label.into(),
            value,
        }
    }
}

impl<T: Clone + PartialEq + 'static> SearchableListItem for SelectOption<T> {
    type Value = T;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.value
    }
}

enum ScanMsg {
    Progress(String),
    Finished(Result<code_konpo_kun::models::ScanResult, ScanError>),
}

pub struct MainView {
    focus_handle: FocusHandle,
    main_hwnd: Option<HwndHandle>,

    project_paths: Vec<PathBuf>,
    files: Vec<ProjectFile>,
    excluded_file_count: usize,
    project_kind: ProjectKind,
    detection_result: String,

    tree_model: TreeModel,
    flat_tree_rows: Vec<FlatTreeRow>,

    settings: AppSettings,
    is_settings_open: bool,

    has_generated_output: bool,
    last_document: Option<ExportDocument>,
    output_parts: Vec<String>,
    preview_text: String,
    preview_lines: Vec<SharedString>,
    preview_content_width_px: f32,

    statistics: ProjectStatistics,
    status_message: String,

    is_busy: bool,
    is_dialog_open: bool,
    is_drag_over: bool,
    cancel_flag: Option<Arc<AtomicBool>>,

    output_format_select: Entity<SelectState<Vec<SelectOption<OutputFormat>>>>,
    secret_handling_select: Entity<SelectState<Vec<SelectOption<SecretHandling>>>>,
    split_tokens_input: Entity<InputState>,
    exclude_patterns_input: Entity<TextareaState>,

    tree_scroll: UniformListScrollHandle,
    files_scroll: UniformListScrollHandle,
    preview_v_scroll: UniformListScrollHandle,
    preview_h_scroll: ScrollHandle,
}

impl Focusable for MainView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl MainView {
    pub fn new(
        main_hwnd: Option<HwndHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = load_settings();

        let format_options = vec![
            SelectOption::new("Markdown", OutputFormat::Markdown),
            SelectOption::new("プレーンテキスト", OutputFormat::PlainText),
        ];
        let format_idx = match settings.output_format {
            OutputFormat::Markdown => 0,
            OutputFormat::PlainText => 1,
        };
        let output_format_select = cx.new(|cx| {
            SelectState::new(
                format_options,
                Some(IndexPath::default().row(format_idx)),
                window,
                cx,
            )
        });

        let secret_options = vec![
            SelectOption::new("除外", SecretHandling::Exclude),
            SelectOption::new("マスク", SecretHandling::Mask),
            SelectOption::new("そのまま", SecretHandling::Include),
        ];
        let secret_idx = match settings.secret_handling {
            SecretHandling::Exclude => 0,
            SecretHandling::Mask => 1,
            SecretHandling::Include => 2,
        };
        let secret_handling_select = cx.new(|cx| {
            SelectState::new(
                secret_options,
                Some(IndexPath::default().row(secret_idx)),
                window,
                cx,
            )
        });

        let split_tokens_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(settings.split_tokens.to_string())
                .placeholder("100000")
                .min(MIN_SPLIT_TOKENS as f64)
                .max(10_000_000.0)
                .step(10_000.0)
        });

        let excludes_text = settings.additional_excludes.join("\n");
        let exclude_patterns_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 3)
                .placeholder("追加除外パターン（1行1件）")
                .default_value(excludes_text)
        });

        cx.subscribe_in(
            &output_format_select,
            window,
            |this, _, event: &SelectEvent<Vec<SelectOption<OutputFormat>>>, _, cx| {
                if let SelectEvent::Confirm(Some(format)) = event
                    && this.settings.output_format != *format
                {
                    this.settings.output_format = *format;
                    this.mark_output_dirty();
                    cx.notify();
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &secret_handling_select,
            window,
            |this, _, event: &SelectEvent<Vec<SelectOption<SecretHandling>>>, _, cx| {
                if let SelectEvent::Confirm(Some(handling)) = event
                    && this.settings.secret_handling != *handling
                {
                    this.settings.secret_handling = *handling;
                    this.mark_output_dirty();
                    this.rebuild_tree();
                    this.update_statistics();
                    cx.notify();
                }
            },
        )
        .detach();

        cx.subscribe_in(
            &split_tokens_input,
            window,
            |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let raw = state.read(cx).value().to_string();
                    if let Ok(parsed) = raw.trim().parse::<usize>()
                        && parsed >= MIN_SPLIT_TOKENS
                        && this.settings.split_tokens != parsed
                    {
                        this.settings.split_tokens = parsed;
                        this.refresh_output_parts(cx);
                    }
                }
                InputEvent::Blur => {
                    let raw = state.read(cx).value().to_string();
                    let clamped = raw
                        .trim()
                        .parse::<usize>()
                        .map(|v| v.max(MIN_SPLIT_TOKENS))
                        .unwrap_or(this.settings.split_tokens.max(MIN_SPLIT_TOKENS));
                    if raw.trim() != clamped.to_string() {
                        state.update(cx, |s, cx| {
                            s.set_value(clamped.to_string(), window, cx);
                        });
                    }
                    if this.settings.split_tokens != clamped {
                        this.settings.split_tokens = clamped;
                        this.refresh_output_parts(cx);
                    }
                }
                _ => {}
            },
        )
        .detach();

        cx.subscribe_in(
            &exclude_patterns_input,
            window,
            |this, state, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let raw = state.read(cx).value().to_string();
                    this.settings.additional_excludes = parse_exclude_patterns(&raw);
                }
            },
        )
        .detach();

        let initial_preview = "プロジェクトフォルダを選択するか、ここへドロップしてください。".to_string();
        let (preview_lines, preview_content_width_px) = compute_preview_lines(&initial_preview);

        let initial_folders: Vec<PathBuf> = settings
            .last_opened_folders
            .iter()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .collect();

        let mut view = Self {
            focus_handle: cx.focus_handle(),
            main_hwnd,
            project_paths: initial_folders,
            files: Vec::new(),
            excluded_file_count: 0,
            project_kind: ProjectKind::NONE,
            detection_result: "未選択".to_string(),
            tree_model: TreeModel::default(),
            flat_tree_rows: Vec::new(),
            settings,
            is_settings_open: false,
            has_generated_output: false,
            last_document: None,
            output_parts: Vec::new(),
            preview_text: initial_preview,
            preview_lines,
            preview_content_width_px,
            statistics: ProjectStatistics::default(),
            status_message: "準備完了".to_string(),
            is_busy: false,
            is_dialog_open: false,
            is_drag_over: false,
            cancel_flag: None,
            output_format_select,
            secret_handling_select,
            split_tokens_input,
            exclude_patterns_input,
            tree_scroll: UniformListScrollHandle::new(),
            files_scroll: UniformListScrollHandle::new(),
            preview_v_scroll: UniformListScrollHandle::new(),
            preview_h_scroll: ScrollHandle::new(),
        };

        if !view.project_paths.is_empty() {
            view.start_load_projects(false, false, true, cx);
        }

        window.focus(&view.focus_handle, cx);

        view
    }

    fn is_modal_blocking(&self) -> bool {
        self.is_busy || self.is_dialog_open
    }

    fn can_generate(&self) -> bool {
        !self.is_busy && self.files.iter().any(|f| self.is_file_effectively_selected(f))
    }

    fn can_use_output(&self) -> bool {
        !self.is_busy && self.has_generated_output
    }

    fn can_refresh(&self) -> bool {
        !self.is_busy && !self.project_paths.is_empty()
    }

    fn is_file_effectively_selected(&self, file: &ProjectFile) -> bool {
        file.is_selected
            && (self.settings.secret_handling != SecretHandling::Exclude || !file.has_secrets())
    }

    fn set_preview_text(&mut self, text: String) {
        let (lines, width) = compute_preview_lines(&text);
        self.preview_text = text;
        self.preview_lines = lines;
        self.preview_content_width_px = width;
    }

    fn sync_excludes_from_input(&mut self, cx: &App) {
        let raw = self.exclude_patterns_input.read(cx).value().to_string();
        self.settings.additional_excludes = parse_exclude_patterns(&raw);
    }

    fn persist_settings_background(&self) {
        let snapshot = self.settings.clone();
        let _ = std::thread::Builder::new()
            .name("save-settings".into())
            .spawn(move || {
                let _ = save_settings(&snapshot);
            });
    }

    fn rebuild_tree(&mut self) {
        let root_name = if self.project_paths.len() == 1 {
            self.project_paths[0]
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string)
                .or_else(|| Some(self.project_paths[0].to_string_lossy().to_string()))
        } else if self.project_paths.len() > 1 {
            Some("Workspace".to_string())
        } else {
            None
        };

        let prev_expanded = self.tree_model.expanded.clone();
        self.tree_model = TreeModel::build(
            root_name.as_deref(),
            &self.files,
            self.settings.secret_handling,
            Some(&prev_expanded),
        );
        self.flat_tree_rows = self.tree_model.flatten_visible();
    }

    fn sync_tree_from_files(&mut self) {
        self.tree_model.recalculate(&self.files);
        self.flat_tree_rows = self.tree_model.flatten_visible();
    }

    fn update_statistics(&mut self) {
        let selected: Vec<&ProjectFile> = self
            .files
            .iter()
            .filter(|f| self.is_file_effectively_selected(f))
            .collect();
        let included_files = selected.len();
        let excluded_files = self.excluded_file_count + self.files.len().saturating_sub(included_files);
        let total_lines = selected.iter().map(|f| f.line_count).sum();
        let total_characters = selected.iter().map(|f| f.content.chars().count()).sum();
        let largest_file = selected
            .iter()
            .max_by_key(|f| f.size)
            .map(|f| f.display_relative_path())
            .unwrap_or_else(|| "-".to_string());
        let most_lines_file = selected
            .iter()
            .max_by_key(|f| f.line_count)
            .map(|f| f.display_relative_path())
            .unwrap_or_else(|| "-".to_string());

        self.statistics = ProjectStatistics {
            included_files,
            excluded_files,
            total_lines,
            total_characters,
            estimated_tokens: estimate_tokens(total_characters),
            output_bytes: self.preview_text.len(),
            output_parts: if self.has_generated_output {
                self.output_parts.len().max(1)
            } else {
                0
            },
            largest_file,
            most_lines_file,
        };
    }

    fn clear_output(&mut self) {
        self.last_document = None;
        self.output_parts.clear();
    }

    fn compute_split_parts(&self) -> Vec<String> {
        let Some(doc) = &self.last_document else {
            return Vec::new();
        };
        if self.settings.split_output {
            let max_chars = max_characters_for_tokens(self.settings.split_tokens.max(MIN_SPLIT_TOKENS));
            split_document(doc, max_chars)
        } else {
            vec![self.preview_text.clone()]
        }
    }

    fn refresh_output_parts(&mut self, cx: &mut Context<Self>) {
        if self.last_document.is_none() || !self.has_generated_output {
            return;
        }
        self.output_parts = self.compute_split_parts();
        self.update_statistics();
        self.status_message = if self.output_parts.len() > 1 {
            format!("保存すると {} ファイルに分かれます", self.output_parts.len())
        } else {
            "保存すると 1 ファイルになります".to_string()
        };
        cx.notify();
    }

    fn mark_output_dirty(&mut self) {
        if self.files.is_empty() {
            return;
        }
        self.has_generated_output = false;
        self.status_message = "出力設定が変更されました。再生成してください".to_string();
    }

    fn add_dropped_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        if self.is_busy {
            return;
        }
        let mut added = false;
        for raw in paths {
            let folder = if raw.is_dir() {
                Some(raw.clone())
            } else {
                raw.parent().map(Path::to_path_buf)
            };
            let Some(folder) = folder else {
                continue;
            };
            if !folder.is_dir() {
                continue;
            }
            let norm = normalize_folder_path(&folder);
            let exists = self.project_paths.iter().any(|existing| {
                existing
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&norm.to_string_lossy())
            });
            if !exists {
                self.project_paths.push(norm);
                added = true;
            }
        }
        if added {
            self.start_load_projects(false, false, false, cx);
        }
    }

    fn browse_folder(&mut self, cx: &mut Context<Self>) {
        if self.is_modal_blocking() {
            return;
        }
        self.is_dialog_open = true;
        cx.notify();

        let mut dialog = rfd::AsyncFileDialog::new().set_title("プロジェクトフォルダを選択");
        if let Some(last) = self.project_paths.last()
            && last.is_dir()
        {
            dialog = dialog.set_directory(last);
        }
        if let Some(hwnd) = self.main_hwnd.as_ref() {
            dialog = dialog.set_parent(hwnd);
        }

        cx.spawn(async move |this, cx| {
            let picked = dialog.pick_folder().await;
            let _ = this.update(cx, |view, cx| {
                view.is_dialog_open = false;
                if let Some(handle) = picked {
                    let norm = normalize_folder_path(handle.path());
                    let exists = view.project_paths.iter().any(|existing| {
                        existing
                            .to_string_lossy()
                            .eq_ignore_ascii_case(&norm.to_string_lossy())
                    });
                    if !exists {
                        view.project_paths.push(norm);
                        view.start_load_projects(false, false, false, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn remove_project(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.is_busy || index >= self.project_paths.len() {
            return;
        }
        self.project_paths.remove(index);
        if self.project_paths.is_empty() {
            self.clear_projects(cx);
        } else {
            self.start_load_projects(false, false, false, cx);
        }
    }

    fn clear_projects(&mut self, cx: &mut Context<Self>) {
        if self.is_busy {
            return;
        }
        self.project_paths.clear();
        self.files.clear();
        self.tree_model = TreeModel::default();
        self.flat_tree_rows.clear();
        self.project_kind = ProjectKind::NONE;
        self.detection_result = "未選択".to_string();
        self.set_preview_text("プロジェクトフォルダを選択するか、ここへドロップしてください。".to_string());
        self.excluded_file_count = 0;
        self.clear_output();
        self.has_generated_output = false;
        self.update_statistics();
        self.status_message = "プロジェクト一覧をクリアしました".to_string();
        self.sync_excludes_from_input(cx);
        self.settings.last_opened_folders.clear();
        self.persist_settings_background();
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.can_refresh() {
            return;
        }
        let regenerate = self.has_generated_output;
        self.start_load_projects(true, regenerate, false, cx);
    }

    fn start_load_projects(
        &mut self,
        keep_selection: bool,
        regenerate_after: bool,
        is_startup: bool,
        cx: &mut Context<Self>,
    ) {
        if self.is_busy {
            return;
        }
        self.sync_excludes_from_input(cx);
        self.settings.last_opened_folders = self
            .project_paths
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect();

        let previous_selection = if keep_selection {
            Some(
                self.files
                    .iter()
                    .map(|f| (f.full_path.to_string_lossy().to_ascii_lowercase(), f.is_selected))
                    .collect::<std::collections::HashMap<String, bool>>(),
            )
        } else {
            None
        };

        let roots = self.project_paths.clone();
        let settings_snapshot = self.settings.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(Arc::clone(&cancel));
        self.is_busy = true;
        self.status_message = "フォルダを解析しています...".to_string();
        cx.notify();

        let (tx, rx) = async_channel::unbounded::<ScanMsg>();
        std::thread::Builder::new()
            .name("project-scanner".into())
            .spawn(move || {
                let res = scan_projects(&roots, &settings_snapshot, &cancel, |msg| {
                    let _ = tx.try_send(ScanMsg::Progress(msg.to_string()));
                });
                let _ = tx.send_blocking(ScanMsg::Finished(res));
            })
            .ok();

        cx.spawn(async move |this, cx| {
            while let Ok(msg) = rx.recv().await {
                match msg {
                    ScanMsg::Progress(text) => {
                        let _ = this.update(cx, |view, cx| {
                            view.status_message = text;
                            cx.notify();
                        });
                    }
                    ScanMsg::Finished(result) => {
                        let _ = this.update(cx, |view, cx| {
                            view.is_busy = false;
                            view.cancel_flag = None;
                            match result {
                                Err(ScanError::Cancelled) => {
                                    view.status_message = "処理をキャンセルしました".to_string();
                                }
                                Ok(mut scan) => {
                                    if let Some(prev) = &previous_selection {
                                        for f in &mut scan.files {
                                            let key = f.full_path.to_string_lossy().to_ascii_lowercase();
                                            if let Some(&was) = prev.get(&key) {
                                                f.is_selected = was;
                                            }
                                        }
                                    }
                                    view.files = scan.files;
                                    view.excluded_file_count = scan.excluded_file_count;
                                    view.project_kind = scan.project_kind;
                                    view.detection_result = scan
                                        .project_kind
                                        .format_detection(!view.project_paths.is_empty());
                                    view.rebuild_tree();
                                    view.clear_output();
                                    view.has_generated_output = false;
                                    let preview = if scan.warnings.is_empty() {
                                        "［生成］を押すと、選択ファイルのプレビューを作成します。".to_string()
                                    } else {
                                        let mut lines = vec!["読み込み警告:".to_string()];
                                        lines.extend(scan.warnings.into_iter().take(20));
                                        lines.join("\n")
                                    };
                                    view.set_preview_text(preview);
                                    view.update_statistics();

                                    if is_startup {
                                        view.status_message = "前回のフォルダを表示しています".to_string();
                                    } else {
                                        let verb = if keep_selection { "再読み込み完了" } else { "読み込み完了" };
                                        view.status_message = format!(
                                            "{verb} ({} プロジェクト): {} 対象 / {} 除外",
                                            view.project_paths.len(),
                                            format_number(view.files.len()),
                                            format_number(view.excluded_file_count),
                                        );
                                    }
                                    view.persist_settings_background();

                                    if regenerate_after && view.can_generate() {
                                        view.start_generate(cx);
                                    }
                                }
                            }
                            cx.notify();
                        });
                        break;
                    }
                }
            }
        })
        .detach();
    }

    fn start_generate(&mut self, cx: &mut Context<Self>) {
        if !self.can_generate() {
            return;
        }
        self.sync_excludes_from_input(cx);
        let selected_files: Vec<ProjectFile> = self
            .files
            .iter()
            .filter(|f| self.is_file_effectively_selected(f))
            .cloned()
            .collect();
        let selected_count = selected_files.len();
        let root_paths: Vec<String> = self
            .project_paths
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect();
        let settings_snapshot = self.settings.clone();

        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(Arc::clone(&cancel));
        self.is_busy = true;
        self.status_message = "プロンプトを生成しています...".to_string();
        cx.notify();

        let (tx, rx) = async_channel::bounded(1);
        std::thread::Builder::new()
            .name("prompt-exporter".into())
            .spawn(move || {
                let refs: Vec<&ProjectFile> = selected_files.iter().collect();
                let res = build_export_document(&root_paths, &refs, &settings_snapshot, &cancel)
                    .map(|doc| {
                        let text = doc.to_text();
                        let parts = if settings_snapshot.split_output {
                            let max_chars = max_characters_for_tokens(
                                settings_snapshot.split_tokens.max(MIN_SPLIT_TOKENS),
                            );
                            split_document(&doc, max_chars)
                        } else {
                            vec![text.clone()]
                        };
                        let _ = save_settings(&settings_snapshot);
                        (doc, text, parts)
                    });
                let _ = tx.send_blocking(res);
            })
            .ok();

        cx.spawn(async move |this, cx| {
            let result = rx.recv().await;
            let _ = this.update(cx, |view, cx| {
                view.is_busy = false;
                view.cancel_flag = None;
                match result {
                    Ok(Ok((doc, text, parts))) => {
                        view.set_preview_text(text);
                        view.last_document = Some(doc);
                        view.output_parts = parts;
                        view.has_generated_output = true;
                        view.update_statistics();
                        view.status_message = if view.output_parts.len() > 1 {
                            format!(
                                "{} ファイルを生成しました（保存すると {} ファイルに分かれます）",
                                format_number(selected_count),
                                view.output_parts.len()
                            )
                        } else {
                            format!("{} ファイルを生成しました", format_number(selected_count))
                        };
                    }
                    _ => {
                        view.status_message = "処理をキャンセルしました".to_string();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn copy_output(&mut self, cx: &mut Context<Self>) {
        if !self.can_use_output() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(self.preview_text.clone()));
        self.status_message = "クリップボードへコピーしました".to_string();
        cx.notify();
    }

    fn save_output(&mut self, cx: &mut Context<Self>) {
        if self.is_modal_blocking() || !self.can_use_output() {
            return;
        }
        self.sync_excludes_from_input(cx);
        self.is_dialog_open = true;
        cx.notify();

        let is_md = self.settings.output_format == OutputFormat::Markdown;
        let default_name = if is_md {
            "project-context.md"
        } else {
            "project-context.txt"
        };
        let mut dialog = rfd::AsyncFileDialog::new()
            .set_title("梱包結果を保存")
            .set_file_name(default_name);
        if is_md {
            dialog = dialog
                .add_filter("Markdown", &["md"])
                .add_filter("すべてのファイル", &["*"]);
        } else {
            dialog = dialog
                .add_filter("テキスト", &["txt"])
                .add_filter("すべてのファイル", &["*"]);
        }
        if !self.settings.output_folder.is_empty() {
            let dir = PathBuf::from(&self.settings.output_folder);
            if dir.is_dir() {
                dialog = dialog.set_directory(&dir);
            }
        }
        if let Some(hwnd) = self.main_hwnd.as_ref() {
            dialog = dialog.set_parent(hwnd);
        }

        let parts = if self.output_parts.is_empty() {
            vec![self.preview_text.clone()]
        } else {
            self.output_parts.clone()
        };
        let mut settings_snapshot = self.settings.clone();

        cx.spawn(async move |this, cx| {
            let picked = dialog.save_file().await;
            let Some(handle) = picked else {
                let _ = this.update(cx, |view, cx| {
                    view.is_dialog_open = false;
                    cx.notify();
                });
                return;
            };
            let target_path = handle.path().to_path_buf();
            let output_folder = target_path
                .parent()
                .map(|p| p.to_string_lossy().to_string());

            let (tx, rx) = async_channel::bounded::<Result<String, String>>(1);
            std::thread::Builder::new()
                .name("save-output".into())
                .spawn(move || {
                    let res = save_output_parts(&target_path, &parts)
                        .map_err(|e| format!("保存エラー: {e}"));
                    if res.is_ok()
                        && let Some(parent) = target_path.parent()
                    {
                        settings_snapshot.output_folder = parent.to_string_lossy().to_string();
                        let _ = save_settings(&settings_snapshot);
                    }
                    let _ = tx.send_blocking(res);
                })
                .ok();

            let write_res = rx.recv().await;
            let _ = this.update(cx, |view, cx| {
                view.is_dialog_open = false;
                if let Some(folder) = output_folder {
                    view.settings.output_folder = folder;
                }
                match write_res {
                    Ok(Ok(msg)) => view.status_message = msg,
                    Ok(Err(err)) => view.status_message = err,
                    Err(_) => view.status_message = "保存処理に失敗しました".to_string(),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn select_all_files(&mut self, selected: bool, cx: &mut Context<Self>) {
        if self.is_busy {
            return;
        }
        for file in &mut self.files {
            file.is_selected = selected;
        }
        self.sync_tree_from_files();
        self.update_statistics();
        cx.notify();
    }

    fn cancel_operation(&mut self, cx: &mut Context<Self>) {
        if let Some(flag) = &self.cancel_flag {
            flag.store(true, Ordering::SeqCst);
        }
        cx.notify();
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let header_btn_style = ButtonCustomVariant::new(cx)
            .color(rgba(0xffffff00).into())
            .foreground(rgb(0xffffff).into())
            .hover(rgba(0xffffff28).into())
            .active(rgba(0xffffff40).into());

        div()
            .w_full()
            .px(px(18.0))
            .py(px(10.0))
            .bg(rgb(0x303F9F))
            .text_color(rgb(0xffffff))
            .flex()
            .items_center()
            .gap(px(12.0))
            // 左：アプリタイトル
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        Icon::new(AssetIconName::Package)
                            .with_size(px(26.0))
                            .text_color(rgb(0xffffff)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(17.0))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .line_height(px(21.0))
                                    .child("コード梱包くん"),
                            )
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .text_color(rgb(0xE0E0E0))
                                    .line_height(px(13.0))
                                    .child("Project2Prompt"),
                            ),
                    ),
            )
            // 中央：プロジェクトフォルダチップ一覧
            .child(
                div()
                    .id("project-chips-box")
                    .flex_1()
                    .min_w_0()
                    .min_h(px(38.0))
                    .max_h(px(72.0))
                    .overflow_y_scroll()
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .bg(rgba(0xffffff1a))
                    .border_1()
                    .border_color(if self.is_drag_over {
                        rgb(0xffffff)
                    } else {
                        rgba(0xffffff20)
                    })
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(6.0))
                    .when(self.project_paths.is_empty(), |this| {
                        this.child(
                            div()
                                .text_size(px(12.5))
                                .text_color(rgba(0xffffffb8))
                                .px(px(4.0))
                                .child("プロジェクトフォルダを追加（複数ドラッグ＆ドロップ対応）"),
                        )
                    })
                    .children(self.project_paths.iter().enumerate().map(|(idx, path)| {
                        let path_text: SharedString = path.to_string_lossy().to_string().into();
                        div()
                            .id(("project-chip", idx))
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .px(px(9.0))
                            .py(px(3.0))
                            .rounded(px(12.0))
                            .bg(rgba(0xffffff36))
                            .child(
                                Icon::new(IconName::Folder)
                                    .with_size(px(13.0))
                                    .text_color(rgb(0xffffff)),
                            )
                            .child(
                                div()
                                    .id(("project-chip-text", idx))
                                    .max_w(px(280.0))
                                    .truncate()
                                    .text_size(px(12.0))
                                    .text_color(rgb(0xffffff))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(path_text.clone()).build(window, cx)
                                    })
                                    .child(path.to_string_lossy().to_string()),
                            )
                            .child(
                                div()
                                    .id(("chip-remove", idx))
                                    .cursor_pointer()
                                    .rounded_full()
                                    .p(px(2.0))
                                    .hover(|s| s.bg(rgba(0xffffff30)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.remove_project(idx, cx);
                                    }))
                                    .child(
                                        Icon::new(IconName::Close)
                                            .with_size(px(11.0))
                                            .text_color(rgb(0xE8EAF6)),
                                    ),
                            )
                    })),
            )
            // 操作ボタン群
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        Button::new("btn-add")
                            .custom(header_btn_style)
                            .border_1()
                            .border_color(rgba(0xffffffc0))
                            .icon(Icon::new(AssetIconName::FolderPlus).with_size(px(15.0)))
                            .label("追加")
                            .disabled(self.is_modal_blocking())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.browse_folder(cx);
                            })),
                    )
                    .child(
                        Button::new("btn-refresh")
                            .custom(header_btn_style)
                            .border_1()
                            .border_color(rgba(0xffffffc0))
                            .icon(Icon::new(IconName::RefreshCw).with_size(px(15.0)))
                            .label("更新")
                            .tooltip("フォルダを読み直して、編集した内容を反映します (F5)")
                            .disabled(!self.can_refresh())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.refresh(cx);
                            })),
                    )
                    .child(
                        Button::new("btn-clear")
                            .custom(header_btn_style)
                            .border_1()
                            .border_color(rgba(0xffffffc0))
                            .icon(Icon::new(AssetIconName::Trash).with_size(px(15.0)))
                            .label("クリア")
                            .disabled(self.is_busy || self.project_paths.is_empty())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.clear_projects(cx);
                            })),
                    ),
            )
            // 右端：検出言語バッジ
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded(px(16.0))
                    .bg(rgba(0xffffff36))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        Icon::new(IconName::CircleCheck)
                            .with_size(px(15.0))
                            .text_color(rgb(0xffffff)),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(rgb(0xffffff))
                            .child(self.detection_result.clone()),
                    ),
            )
    }

    fn render_tree_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let row_count = self.flat_tree_rows.len();

        div()
            .size_full()
            .rounded(px(8.0))
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(14.0))
                    .py(px(10.0))
                    .border_b_1()
                    .border_color(theme.border)
                    .text_size(px(13.5))
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("フォルダツリー"),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .p(px(4.0))
                    .child(
                        uniform_list(
                            "folder-tree-list",
                            row_count,
                            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                let theme = cx.theme();
                                range
                                    .map(|idx| {
                                        let row = &this.flat_tree_rows[idx];
                                        let key_expand = row.key.clone();
                                        let key_check = row.key.clone();
                                        let indent = px((row.depth as f32) * 16.0);
                                        let checked = row.selection == TriState::Checked;
                                        let indeterminate =
                                            row.selection == TriState::Indeterminate;

                                        div()
                                            .id(("tree-row", idx))
                                            .w_full()
                                            .h(px(28.0))
                                            .px(px(6.0))
                                            .pr(px(12.0))
                                            .pl(indent + px(6.0))
                                            .rounded(px(4.0))
                                            .hover(|s| s.bg(theme.list_hover))
                                            .flex()
                                            .items_center()
                                            .gap(px(5.0))
                                            .child(if row.is_dir {
                                                div()
                                                    .id(("tree-exp", idx))
                                                    .w(px(18.0))
                                                    .h(px(18.0))
                                                    .flex_shrink_0()
                                                    .cursor_pointer()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .rounded(px(3.0))
                                                    .hover(|s| s.bg(theme.muted))
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            this.tree_model
                                                                .toggle_expanded(&key_expand);
                                                            this.flat_tree_rows =
                                                                this.tree_model.flatten_visible();
                                                            cx.notify();
                                                        },
                                                    ))
                                                    .child(
                                                        Icon::new(if row.is_expanded {
                                                            IconName::ChevronDown
                                                        } else {
                                                            IconName::ChevronRight
                                                        })
                                                        .with_size(px(13.0))
                                                        .text_color(theme.muted_foreground),
                                                    )
                                                    .into_any_element()
                                            } else {
                                                div().w(px(18.0)).flex_shrink_0().into_any_element()
                                            })
                                            .child(
                                                Checkbox::new(("tree-chk", idx))
                                                    .accessibility_label(row.name.clone())
                                                    .checked(checked)
                                                    .indeterminate(indeterminate)
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            if this.is_busy {
                                                                return;
                                                            }
                                                            if this.tree_model.toggle_node(
                                                                &key_check,
                                                                &mut this.files,
                                                            ) {
                                                                this.flat_tree_rows = this
                                                                    .tree_model
                                                                    .flatten_visible();
                                                                this.update_statistics();
                                                                cx.notify();
                                                            }
                                                        },
                                                    )),
                                            )
                                            .child(
                                                Icon::new(if row.is_dir {
                                                    if row.is_expanded {
                                                        IconName::FolderOpen
                                                    } else {
                                                        IconName::Folder
                                                    }
                                                } else {
                                                    IconName::FileText
                                                })
                                                .with_size(px(15.0))
                                                .text_color(if row.is_dir {
                                                    rgb(0x455A64).into()
                                                } else {
                                                    theme.muted_foreground
                                                }),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(px(12.5))
                                                    .child(row.name.clone()),
                                            )
                                    })
                                    .collect()
                            }),
                        )
                        .size_full()
                        .track_scroll(&self.tree_scroll),
                    )
                    .child(Scrollbar::vertical(&self.tree_scroll).viewport_from_layout()),
            )
    }

    fn render_files_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let file_count = self.files.len();

        div()
            .size_full()
            .rounded(px(8.0))
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(14.0))
                    .py(px(7.0))
                    .border_b_1()
                    .border_color(theme.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child("ファイル一覧"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                Button::new("btn-select-all")
                                    .ghost()
                                    .small()
                                    .label("すべて選択")
                                    .disabled(self.is_busy || self.files.is_empty())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.select_all_files(true, cx);
                                    })),
                            )
                            .child(
                                Button::new("btn-clear-sel")
                                    .ghost()
                                    .small()
                                    .label("選択解除")
                                    .disabled(self.is_busy || self.files.is_empty())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.select_all_files(false, cx);
                                    })),
                            ),
                    ),
            )
            // 列ヘッダ
            .child(
                div()
                    .flex_shrink_0()
                    .h(px(30.0))
                    .pl(px(10.0))
                    .pr(px(14.0))
                    .bg(theme.table_head)
                    .border_b_1()
                    .border_color(theme.border)
                    .flex()
                    .items_center()
                    .text_size(px(11.5))
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(theme.table_head_foreground)
                    .child(div().w(px(42.0)).flex_shrink_0().child("対象"))
                    .child(div().flex_1().min_w_0().child("相対パス"))
                    .child(
                        div()
                            .w(px(72.0))
                            .flex_shrink_0()
                            .text_right()
                            .pr(px(8.0))
                            .child("行数"),
                    )
                    .child(
                        div()
                            .w(px(46.0))
                            .flex_shrink_0()
                            .text_center()
                            .child("警告"),
                    ),
            )
            // 仮想スクロール一覧
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        uniform_list(
                            "files-data-list",
                            file_count,
                            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                let theme = cx.theme();
                                let exclude_secrets =
                                    this.settings.secret_handling == SecretHandling::Exclude;
                                range
                                    .map(|idx| {
                                        let file = &this.files[idx];
                                        let rel = file.display_relative_path();
                                        let lines_str = format_number(file.line_count);
                                        let has_secrets = file.has_secrets();
                                        let secret_summary: SharedString =
                                            file.secret_summary().into();
                                        let dimmed = exclude_secrets && has_secrets;

                                        div()
                                            .id(("file-row", idx))
                                            .w_full()
                                            .h(px(32.0))
                                            .pl(px(10.0))
                                            .pr(px(14.0))
                                            .border_b_1()
                                            .border_color(theme.table_row_border)
                                            .when(idx % 2 == 1, |s| s.bg(theme.table_even))
                                            .hover(|s| s.bg(theme.table_hover))
                                            .when(dimmed, |s| s.opacity(0.45))
                                            .flex()
                                            .items_center()
                                            .child(
                                                div().w(px(42.0)).flex_shrink_0().child(
                                                    Checkbox::new(("file-chk", idx))
                                                        .accessibility_label(rel.clone())
                                                        .checked(file.is_selected)
                                                        .disabled(dimmed)
                                                        .on_click(cx.listener(
                                                            move |this, next_checked, _, cx| {
                                                                if this.is_busy {
                                                                    return;
                                                                }
                                                                if let Some(f) =
                                                                    this.files.get_mut(idx)
                                                                {
                                                                    f.is_selected = *next_checked;
                                                                    this.sync_tree_from_files();
                                                                    this.update_statistics();
                                                                    cx.notify();
                                                                }
                                                            },
                                                        )),
                                                ),
                                            )
                                            .child(
                                                div()
                                                    .id(("file-path", idx))
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(px(12.5))
                                                    .child(rel),
                                            )
                                            .child(
                                                div()
                                                    .w(px(72.0))
                                                    .flex_shrink_0()
                                                    .text_right()
                                                    .pr(px(8.0))
                                                    .text_size(px(12.0))
                                                    .text_color(theme.muted_foreground)
                                                    .child(lines_str),
                                            )
                                            .child(
                                                div()
                                                    .w(px(46.0))
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .when(has_secrets, |cell| {
                                                        let summary = secret_summary.clone();
                                                        cell.child(
                                                            div()
                                                                .id(("secret-warn", idx))
                                                                .p(px(3.0))
                                                                .tooltip(move |window, cx| {
                                                                    Tooltip::new(summary.clone())
                                                                        .build(window, cx)
                                                                })
                                                                .child(
                                                                    Icon::new(
                                                                        AssetIconName::ShieldAlert,
                                                                    )
                                                                    .with_size(px(16.0))
                                                                    .text_color(rgb(0xF57C00)),
                                                                ),
                                                        )
                                                    }),
                                            )
                                    })
                                    .collect()
                            }),
                        )
                        .size_full()
                        .track_scroll(&self.files_scroll),
                    )
                    .child(Scrollbar::vertical(&self.files_scroll).viewport_from_layout()),
            )
    }

    fn render_settings_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (muted_bg, border_color, muted_fg) = {
            let theme = cx.theme();
            (
                theme.muted.opacity(0.35),
                theme.border,
                theme.muted_foreground,
            )
        };
        let split_on = self.settings.split_output;

        div()
            .flex_shrink_0()
            .px(px(14.0))
            .py(px(10.0))
            .bg(muted_bg)
            .border_b_1()
            .border_color(border_color)
            .flex()
            .flex_col()
            .gap(px(8.0))
            // 出力形式 & 秘密情報 Select
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(muted_fg)
                                    .child("出力形式"),
                            )
                            .child(Select::new(&self.output_format_select).small()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(muted_fg)
                                    .child("秘密情報"),
                            )
                            .child(Select::new(&self.secret_handling_select).small()),
                    ),
            )
            // オプションチェックボックス群
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_x(px(14.0))
                    .gap_y(px(6.0))
                    .child(self.render_setting_checkbox(
                        "chk-tree",
                        "ディレクトリツリー",
                        self.settings.include_directory_tree,
                        |s, v| s.include_directory_tree = v,
                        cx,
                    ))
                    .child(self.render_setting_checkbox(
                        "chk-info",
                        "ファイル情報",
                        self.settings.include_file_info,
                        |s, v| s.include_file_info = v,
                        cx,
                    ))
                    .child(self.render_setting_checkbox(
                        "chk-comments",
                        "コメント削除",
                        self.settings.remove_comments,
                        |s, v| s.remove_comments = v,
                        cx,
                    ))
                    .child(self.render_setting_checkbox(
                        "chk-trim",
                        "末尾空白削除",
                        self.settings.trim_trailing_whitespace,
                        |s, v| s.trim_trailing_whitespace = v,
                        cx,
                    ))
                    .child(self.render_setting_checkbox(
                        "chk-blank",
                        "空行整理",
                        self.settings.normalize_blank_lines,
                        |s, v| s.normalize_blank_lines = v,
                        cx,
                    ))
                    .child(self.render_setting_checkbox(
                        "chk-region",
                        "#region削除",
                        self.settings.remove_regions,
                        |s, v| s.remove_regions = v,
                        cx,
                    ))
                    .child(self.render_setting_checkbox(
                        "chk-linenum",
                        "行番号追加",
                        self.settings.add_line_numbers,
                        |s, v| s.add_line_numbers = v,
                        cx,
                    )),
            )
            // 分割保存設定
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        Checkbox::new("chk-split")
                            .label("分割して保存")
                            .tooltip("保存するとき、推定トークン数の上限ごとにファイルを分けます。ファイルの途中では区切りません（1ファイルだけで上限を超えるときを除く）")
                            .checked(split_on)
                            .on_click(cx.listener(|this, next, _, cx| {
                                this.settings.split_output = *next;
                                this.refresh_output_parts(cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        div().w(px(120.0)).flex_shrink_0().child(
                            NumberInput::new(&self.split_tokens_input)
                                .small()
                                .disabled(!split_on)
                                .accessibility_label("分割上限トークン"),
                        ),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(muted_fg)
                            .child("トークン / ファイル（推定）"),
                    ),
            )
            // 追加除外パターン
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(muted_fg)
                            .child("追加除外パターン（1行1件）"),
                    )
                    .child(Textarea::new(&self.exclude_patterns_input).small()),
            )
    }

    fn render_setting_checkbox(
        &self,
        id: &'static str,
        label: &'static str,
        checked: bool,
        assign: fn(&mut AppSettings, bool),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        Checkbox::new(id)
            .label(label)
            .checked(checked)
            .on_click(cx.listener(move |this, next, _, cx| {
                assign(&mut this.settings, *next);
                this.mark_output_dirty();
                cx.notify();
            }))
    }

    fn render_preview_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let line_count = self.preview_lines.len();
        let mono_font = theme.mono_font_family.clone();

        div()
            .size_full()
            .rounded(px(8.0))
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(14.0))
                    .py(px(10.0))
                    .border_b_1()
                    .border_color(theme.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child("出力プレビュー"),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.muted_foreground)
                            .child("UTF-8 / BOMなし"),
                    ),
            )
            .when(self.is_settings_open, |this| {
                this.child(self.render_settings_panel(cx))
            })
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("preview-h-scroll")
                            .size_full()
                            .overflow_x_scroll()
                            .track_scroll(&self.preview_h_scroll)
                            .child(
                                div()
                                    .min_w_full()
                                    .w(px(self.preview_content_width_px))
                                    .h_full()
                                    .py(px(8.0))
                                    .child(
                                        uniform_list(
                                            "preview-lines",
                                            line_count,
                                            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                                                let theme = cx.theme();
                                                range
                                                    .map(|idx| {
                                                        let line = this.preview_lines[idx].clone();
                                                        div()
                                                            .w_full()
                                                            .h(px(19.0))
                                                            .px(px(12.0))
                                                            .font_family(mono_font.clone())
                                                            .text_size(px(12.0))
                                                            .line_height(px(19.0))
                                                            .text_color(theme.foreground)
                                                            .whitespace_nowrap()
                                                            .child(line)
                                                    })
                                                    .collect()
                                            }),
                                        )
                                        .size_full()
                                        .track_scroll(&self.preview_v_scroll),
                                    ),
                            ),
                    )
                    .child(Scrollbar::vertical(&self.preview_v_scroll).viewport_from_layout())
                    .child(Scrollbar::horizontal(&self.preview_h_scroll)),
            )
    }

    fn render_stats_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let s = &self.statistics;

        div()
            .flex_shrink_0()
            .mx(px(12.0))
            .mb(px(8.0))
            .px(px(14.0))
            .py(px(8.0))
            .rounded(px(8.0))
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .flex()
            .items_center()
            .gap(px(12.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(render_stat_cell("対象ファイル", format_number(s.included_files), theme))
                    .child(render_stat_cell("除外ファイル", format_number(s.excluded_files), theme))
                    .child(render_stat_cell("総行数", format_number(s.total_lines), theme))
                    .child(render_stat_cell("文字数", format_number(s.total_characters), theme))
                    .child(render_stat_cell("推定トークン", format_number(s.estimated_tokens), theme))
                    .child(render_stat_cell(
                        "出力サイズ (byte)",
                        format_number(s.output_bytes),
                        theme,
                    ))
                    .child(render_stat_cell("保存ファイル数", format_number(s.output_parts), theme)),
            )
            .child(
                div()
                    .w(px(250.0))
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_size(px(11.0))
                            .text_color(theme.muted_foreground)
                            .child(format!("最大: {}", s.largest_file)),
                    )
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_size(px(11.0))
                            .text_color(theme.muted_foreground)
                            .child(format!("最多行: {}", s.most_lines_file)),
                    ),
            )
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();

        div()
            .flex_shrink_0()
            .px(px(14.0))
            .py(px(9.0))
            .bg(theme.background)
            .border_t_1()
            .border_color(theme.border)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .when(self.is_busy, |this| {
                        this.child(Spinner::new().small().color(rgb(0x303F9F).into()))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(theme.foreground)
                            .child(self.status_message.clone()),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .when(self.is_busy, |this| {
                        this.child(
                            Button::new("btn-cancel")
                                .ghost()
                                .label("キャンセル")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_operation(cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("btn-settings")
                            .outline()
                            .icon(Icon::new(IconName::Settings).with_size(px(15.0)))
                            .label("設定")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.is_settings_open = !this.is_settings_open;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("btn-copy")
                            .outline()
                            .icon(Icon::new(IconName::Copy).with_size(px(15.0)))
                            .label("コピー")
                            .disabled(!self.can_use_output())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.copy_output(cx);
                            })),
                    )
                    .child(
                        Button::new("btn-save")
                            .outline()
                            .icon(Icon::new(AssetIconName::Save).with_size(px(15.0)))
                            .label("保存")
                            .disabled(self.is_modal_blocking() || !self.can_use_output())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_output(cx);
                            })),
                    )
                    .child(
                        Button::new("btn-generate")
                            .primary()
                            .icon(Icon::new(AssetIconName::Package).with_size(px(15.0)))
                            .label("生成")
                            .disabled(!self.can_generate())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.start_generate(cx);
                            })),
                    ),
            )
    }
}

impl Render for MainView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !cx.has_active_drag() {
            self.is_drag_over = false;
        }
        let theme = cx.theme();

        div()
            .id("main-root")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(rgb(0xF3F4F8))
            .text_color(theme.foreground)
            .flex()
            .flex_col()
            .on_action(cx.listener(|this, _: &Refresh, _, cx| {
                this.refresh(cx);
            }))
            .on_drag_move::<ExternalPaths>(cx.listener(
                |this, ev: &DragMoveEvent<ExternalPaths>, _, cx| {
                    let inside = ev.bounds.contains(&ev.event.position) && !this.is_modal_blocking();
                    if this.is_drag_over != inside {
                        this.is_drag_over = inside;
                        cx.notify();
                    }
                },
            ))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.is_drag_over = false;
                this.add_dropped_paths(paths.paths(), cx);
            }))
            .child(self.render_header(cx))
            .child(
                div().flex_1().min_h_0().p(px(12.0)).child(
                    h_resizable("main-panes")
                        .child(
                            resizable_panel()
                                .size(px(240.0))
                                .size_range(px(180.0)..px(480.0))
                                .fixed()
                                .child(self.render_tree_pane(cx)),
                        )
                        .child(
                            resizable_panel()
                                .size_range(px(340.0)..px(10_000.0))
                                .child(self.render_files_pane(cx)),
                        )
                        .child(
                            resizable_panel()
                                .size(px(380.0))
                                .size_range(px(290.0)..px(820.0))
                                .fixed()
                                .child(self.render_preview_pane(cx)),
                        ),
                ),
            )
            .child(self.render_stats_bar(cx))
            .child(self.render_footer(cx))
    }
}

fn render_stat_cell(
    label: &'static str,
    value: String,
    theme: &gpui_kit::component::Theme,
) -> impl IntoElement {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(1.0))
        .child(
            div()
                .text_size(px(11.0))
                .text_color(theme.muted_foreground)
                .truncate()
                .child(label),
        )
        .child(
            div()
                .text_size(px(14.0))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(value),
        )
}

fn parse_exclude_patterns(raw: &str) -> Vec<String> {
    raw.split(['\r', '\n', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn compute_preview_lines(text: &str) -> (Vec<SharedString>, f32) {
    let mut max_cols = 40.0f32;
    let mut lines = Vec::new();
    for line in text.split('\n') {
        let mut cols = 0.0f32;
        for ch in line.chars() {
            if ch.is_ascii() {
                cols += if ch == '\t' { 4.0 } else { 1.0 };
            } else {
                cols += 1.9;
            }
        }
        if cols > max_cols {
            max_cols = cols;
        }
        lines.push(SharedString::from(line.to_string()));
    }
    if lines.is_empty() {
        lines.push(SharedString::from(""));
    }
    let width_px = (max_cols * 7.6 + 32.0).max(320.0);
    (lines, width_px)
}

fn format_number(n: usize) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (idx, &b) in bytes.iter().enumerate() {
        if idx > 0 && (bytes.len() - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}
