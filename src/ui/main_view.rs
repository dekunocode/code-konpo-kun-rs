use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui_kit::assets::IconName as AssetIconName;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{
    Input, InputEvent, InputState, NumberInput, Textarea, TextareaState,
};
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
    App, ClickEvent, ClipboardItem, Context, DragMoveEvent, Entity, ExternalPaths, FocusHandle,
    Focusable, IntoElement, ListAlignment, ListOffset, ListState, Render, ScrollHandle, ScrollStrategy,
    SharedString, UniformListScrollHandle, Window, div, list, px, rgb, rgba, uniform_list,
};

use code_konpo_kun::exporter::{build_export_document, estimate_tokens, max_characters_for_tokens};
use code_konpo_kun::models::{
    AppSettings, ExportDocument, OutputFormat, ProjectFile, ProjectKind, ProjectStatistics,
    SecretHandling,
};
use code_konpo_kun::safe_io::save_output_parts;
use code_konpo_kun::scanner::{ScanError, normalize_folder_path, path_identity_key, scan_projects};
use code_konpo_kun::settings::{MIN_SPLIT_TOKENS, load_settings, save_settings};
use code_konpo_kun::splitter::split_document;
use code_konpo_kun::tree::{FlatTreeRow, TreeModel, TriState};

use crate::{CopyOutput, EscapeAction, Generate, Refresh, SaveOutput, ToggleSettings};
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileSortColumn {
    Selected,
    Path,
    Lines,
    Warning,
}

enum ScanMsg {
    Progress(String),
    Finished(Result<code_konpo_kun::models::ScanResult, ScanError>),
}

pub struct MainView {
    focus_handle: FocusHandle,
    #[cfg_attr(not(windows), allow(dead_code))]
    main_hwnd: Option<HwndHandle>,

    project_paths: Vec<PathBuf>,
    files: Vec<ProjectFile>,
    visible_file_indices: Vec<usize>,
    file_sort_column: FileSortColumn,
    file_sort_ascending: bool,
    file_filter_query: String,
    filter_warnings_only: bool,
    secret_file_count: usize,
    excluded_file_count: usize,
    scan_warnings: Vec<String>,
    is_warnings_open: bool,
    project_kind: ProjectKind,
    detection_result: String,

    tree_model: TreeModel,
    flat_tree_rows: Vec<FlatTreeRow>,

    settings: AppSettings,
    is_settings_open: bool,

    has_generated_output: bool,
    last_document: Option<ExportDocument>,
    full_output_text: String,
    output_parts: Vec<String>,
    selected_preview_part: Option<usize>,
    preview_text: String,
    preview_lines: Vec<SharedString>,
    preview_content_width_px: f32,
    preview_estimated_tokens: usize,
    preview_word_wrap: bool,

    statistics: ProjectStatistics,
    status_message: String,
    feedback_badge: Option<(&'static str, bool)>,
    feedback_seq: u64,

    is_busy: bool,
    is_dialog_open: bool,
    is_drag_over: bool,
    cancel_flag: Option<Arc<AtomicBool>>,
    settings_save_tx: async_channel::Sender<AppSettings>,

    output_format_select: Entity<SelectState<Vec<SelectOption<OutputFormat>>>>,
    secret_handling_select: Entity<SelectState<Vec<SelectOption<SecretHandling>>>>,
    split_tokens_input: Entity<InputState>,
    exclude_patterns_input: Entity<TextareaState>,
    file_filter_input: Entity<InputState>,

    tree_scroll: UniformListScrollHandle,
    files_scroll: UniformListScrollHandle,
    preview_v_scroll: UniformListScrollHandle,
    preview_h_scroll: ScrollHandle,
    preview_wrap_list: ListState,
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

        let file_filter_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("パスで絞り込み...")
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
                    this.update_statistics();
                    this.persist_settings_background();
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
                    this.persist_settings_background();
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
                    this.persist_settings_background();
                }
                _ => {}
            },
        )
        .detach();

        cx.subscribe_in(
            &exclude_patterns_input,
            window,
            |this, state, event: &InputEvent, _, cx| match event {
                InputEvent::Change => {
                    let raw = state.read(cx).value().to_string();
                    this.settings.additional_excludes = parse_exclude_patterns(&raw);
                }
                InputEvent::Blur => {
                    let raw = state.read(cx).value().to_string();
                    this.settings.additional_excludes = parse_exclude_patterns(&raw);
                    this.persist_settings_background();
                }
                _ => {}
            },
        )
        .detach();

        cx.subscribe_in(
            &file_filter_input,
            window,
            |this, state, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let query = state.read(cx).value().to_string();
                    if this.file_filter_query != query {
                        this.file_filter_query = query;
                        this.rebuild_visible_files();
                        cx.notify();
                    }
                }
            },
        )
        .detach();

        let (settings_save_tx, settings_save_rx) = async_channel::unbounded::<AppSettings>();
        let _ = std::thread::Builder::new()
            .name("settings-saver".into())
            .spawn(move || {
                while let Ok(mut latest) = settings_save_rx.recv_blocking() {
                    while let Ok(newer) = settings_save_rx.try_recv() {
                        latest = newer;
                    }
                    let _ = save_settings(&latest);
                }
            });

        let initial_preview = "プロジェクトフォルダを選択するか、ここへドロップしてください。".to_string();
        let (preview_lines, preview_content_width_px) = compute_preview_lines(&initial_preview);
        let preview_estimated_tokens = estimate_tokens(initial_preview.chars().count());
        let preview_wrap_list = ListState::new(preview_lines.len(), ListAlignment::Top, px(240.0));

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
            visible_file_indices: Vec::new(),
            file_sort_column: FileSortColumn::Path,
            file_sort_ascending: true,
            file_filter_query: String::new(),
            filter_warnings_only: false,
            secret_file_count: 0,
            excluded_file_count: 0,
            scan_warnings: Vec::new(),
            is_warnings_open: false,
            project_kind: ProjectKind::NONE,
            detection_result: "未選択".to_string(),
            tree_model: TreeModel::default(),
            flat_tree_rows: Vec::new(),
            settings,
            is_settings_open: false,
            has_generated_output: false,
            last_document: None,
            full_output_text: String::new(),
            output_parts: Vec::new(),
            selected_preview_part: None,
            preview_text: initial_preview,
            preview_lines,
            preview_content_width_px,
            preview_estimated_tokens,
            preview_word_wrap: false,
            statistics: ProjectStatistics::default(),
            status_message: "準備完了".to_string(),
            feedback_badge: None,
            feedback_seq: 0,
            is_busy: false,
            is_dialog_open: false,
            is_drag_over: false,
            cancel_flag: None,
            settings_save_tx,
            output_format_select,
            secret_handling_select,
            split_tokens_input,
            exclude_patterns_input,
            file_filter_input,
            tree_scroll: UniformListScrollHandle::new(),
            files_scroll: UniformListScrollHandle::new(),
            preview_v_scroll: UniformListScrollHandle::new(),
            preview_h_scroll: ScrollHandle::new(),
            preview_wrap_list,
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
        let line_count = lines.len();
        self.preview_estimated_tokens = estimate_tokens(text.chars().count());
        self.preview_text = text;
        self.preview_lines = lines;
        self.preview_content_width_px = width;
        self.preview_wrap_list.reset(line_count);
        self.preview_v_scroll.scroll_to_item(0, ScrollStrategy::Top);
    }

    fn is_file_filter_active(&self) -> bool {
        !self.file_filter_query.trim().is_empty() || self.filter_warnings_only
    }

    fn rebuild_visible_files(&mut self) {
        let query = self.file_filter_query.trim().to_ascii_lowercase();
        let warnings_only = self.filter_warnings_only;
        let mut indices: Vec<usize> = self
            .files
            .iter()
            .enumerate()
            .filter(|(_, f)| {
                if warnings_only && !f.has_secrets() {
                    return false;
                }
                if query.is_empty() {
                    return true;
                }
                f.display_relative_path().to_ascii_lowercase().contains(&query)
            })
            .map(|(idx, _)| idx)
            .collect();

        let col = self.file_sort_column;
        let asc = self.file_sort_ascending;
        let files = &self.files;
        indices.sort_by(|&a, &b| {
            let fa = &files[a];
            let fb = &files[b];
            let ord = match col {
                FileSortColumn::Selected => fa.is_selected.cmp(&fb.is_selected),
                FileSortColumn::Path => fa
                    .display_relative_path()
                    .to_ascii_lowercase()
                    .cmp(&fb.display_relative_path().to_ascii_lowercase()),
                FileSortColumn::Lines => fa.line_count.cmp(&fb.line_count),
                FileSortColumn::Warning => fa.secret_findings.len().cmp(&fb.secret_findings.len()),
            };
            let ord = if asc { ord } else { ord.reverse() };
            ord.then_with(|| {
                fa.display_relative_path()
                    .to_ascii_lowercase()
                    .cmp(&fb.display_relative_path().to_ascii_lowercase())
            })
        });
        self.visible_file_indices = indices;
    }

    fn toggle_sort_column(&mut self, col: FileSortColumn, cx: &mut Context<Self>) {
        if self.file_sort_column == col {
            self.file_sort_ascending = !self.file_sort_ascending;
        } else {
            self.file_sort_column = col;
            self.file_sort_ascending = matches!(col, FileSortColumn::Path);
        }
        self.rebuild_visible_files();
        cx.notify();
    }

    fn close_settings(&mut self, cx: &mut Context<Self>) {
        if self.is_settings_open {
            self.is_settings_open = false;
            self.sync_excludes_from_input(cx);
            self.persist_settings_background();
            cx.notify();
        }
    }

    fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        if self.is_dialog_open {
            return;
        }
        if self.is_settings_open {
            self.close_settings(cx);
        } else {
            self.is_warnings_open = false;
            self.is_settings_open = true;
            cx.notify();
        }
    }

    fn handle_escape(&mut self, cx: &mut Context<Self>) {
        if self.is_dialog_open {
            return;
        }
        if self.is_warnings_open {
            self.is_warnings_open = false;
            cx.notify();
            return;
        }
        if self.is_settings_open {
            self.close_settings(cx);
            return;
        }
        if self.is_busy {
            self.cancel_operation(cx);
        }
    }

    fn is_text_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.file_filter_input
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx)
            || self
                .split_tokens_input
                .read(cx)
                .focus_handle(cx)
                .contains_focused(window, cx)
            || self
                .exclude_patterns_input
                .read(cx)
                .focus_handle(cx)
                .contains_focused(window, cx)
    }

    fn sync_excludes_from_input(&mut self, cx: &App) {
        let raw = self.exclude_patterns_input.read(cx).value().to_string();
        self.settings.additional_excludes = parse_exclude_patterns(&raw);
    }

    fn persist_settings_background(&self) {
        let _ = self.settings_save_tx.try_send(self.settings.clone());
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

        let output_bytes = if self.has_generated_output {
            self.full_output_text.len()
        } else {
            0
        };
        let output_estimated_tokens = if self.has_generated_output {
            estimate_tokens(self.full_output_text.chars().count())
        } else {
            0
        };

        self.statistics = ProjectStatistics {
            included_files,
            excluded_files,
            total_lines,
            total_characters,
            estimated_tokens: estimate_tokens(total_characters),
            output_estimated_tokens,
            output_bytes,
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
        self.full_output_text.clear();
        self.output_parts.clear();
        self.selected_preview_part = None;
        self.clear_feedback();
    }

    fn compute_split_parts(&self) -> Vec<String> {
        let Some(doc) = &self.last_document else {
            return Vec::new();
        };
        if self.settings.split_output {
            let max_chars = max_characters_for_tokens(self.settings.split_tokens.max(MIN_SPLIT_TOKENS));
            split_document(doc, max_chars)
        } else {
            vec![self.full_output_text.clone()]
        }
    }

    fn select_preview_part(&mut self, part: Option<usize>, cx: &mut Context<Self>) {
        if !self.has_generated_output {
            return;
        }
        let target = match part {
            Some(idx) if idx < self.output_parts.len() => {
                self.selected_preview_part = Some(idx);
                self.output_parts[idx].clone()
            }
            _ => {
                self.selected_preview_part = None;
                self.full_output_text.clone()
            }
        };
        self.set_preview_text(target);
        cx.notify();
    }

    fn active_copy_text(&self) -> (&str, Option<(usize, usize)>) {
        if let Some(idx) = self.selected_preview_part
            && let Some(part) = self.output_parts.get(idx)
            && self.output_parts.len() > 1
        {
            return (part.as_str(), Some((idx + 1, self.output_parts.len())));
        }
        if !self.full_output_text.is_empty() {
            (self.full_output_text.as_str(), None)
        } else {
            (self.preview_text.as_str(), None)
        }
    }

    fn refresh_output_parts(&mut self, cx: &mut Context<Self>) {
        if self.last_document.is_none() || !self.has_generated_output {
            return;
        }
        self.output_parts = self.compute_split_parts();
        if self.output_parts.len() <= 1
            || self
                .selected_preview_part
                .is_some_and(|i| i >= self.output_parts.len())
        {
            self.selected_preview_part = None;
            self.set_preview_text(self.full_output_text.clone());
        } else if let Some(idx) = self.selected_preview_part {
            self.set_preview_text(self.output_parts[idx].clone());
        }
        self.update_statistics();
        self.status_message = if self.output_parts.len() > 1 {
            format!("保存すると {} ファイルに分かれます", self.output_parts.len())
        } else {
            "保存すると 1 ファイルになります".to_string()
        };
        cx.notify();
    }

    fn mark_output_dirty(&mut self) {
        self.mark_output_dirty_with_reason("出力設定が変更されました。再生成してください");
    }

    fn mark_output_dirty_with_reason(&mut self, reason: &str) {
        if self.files.is_empty() {
            return;
        }
        let was_viewing_part = self.selected_preview_part.is_some();
        self.has_generated_output = false;
        self.output_parts.clear();
        self.selected_preview_part = None;
        if was_viewing_part && !self.full_output_text.is_empty() {
            self.set_preview_text(self.full_output_text.clone());
        }
        self.status_message = reason.to_string();
    }

    fn jump_to_file_in_preview(&mut self, file_idx: usize, cx: &mut Context<Self>) {
        let Some(file) = self.files.get(file_idx) else {
            return;
        };
        let target_path = file.display_relative_path();
        if !self.has_generated_output {
            self.status_message = "プレビューを生成すると該当ファイルへジャンプできます".to_string();
            cx.notify();
            return;
        }

        let mut found_line = find_file_header_line(&self.preview_lines, &target_path);
        if found_line.is_none() && self.output_parts.len() > 1 {
            for (part_idx, part_text) in self.output_parts.iter().enumerate() {
                if find_file_header_line_in_str(part_text, &target_path).is_some() {
                    self.select_preview_part(Some(part_idx), cx);
                    found_line = find_file_header_line(&self.preview_lines, &target_path);
                    break;
                }
            }
            if found_line.is_none() && self.selected_preview_part.is_some() {
                self.select_preview_part(None, cx);
                found_line = find_file_header_line(&self.preview_lines, &target_path);
            }
        }

        if let Some(line_idx) = found_line {
            self.preview_v_scroll
                .scroll_to_item(line_idx, ScrollStrategy::Top);
            self.preview_wrap_list.scroll_to(ListOffset {
                item_ix: line_idx,
                offset_in_item: px(0.0),
            });
            self.status_message = format!("プレビューへジャンプしました: {target_path}");
        } else {
            self.status_message = format!("現在の出力に含まれていません: {target_path}");
        }
        cx.notify();
    }

    fn push_unique_project_path(&mut self, path: &Path) -> bool {
        let norm = normalize_folder_path(path);
        let norm_key = path_identity_key(&norm);
        if self
            .project_paths
            .iter()
            .any(|existing| path_identity_key(existing) == norm_key)
        {
            return false;
        }
        self.project_paths.push(norm);
        true
    }

    fn add_dropped_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        if self.is_modal_blocking() || self.is_settings_open || self.is_warnings_open {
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
            if self.push_unique_project_path(&folder) {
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
        #[cfg(windows)]
        if let Some(hwnd) = self.main_hwnd.as_ref() {
            dialog = dialog.set_parent(hwnd);
        }

        cx.spawn(async move |this, cx| {
            let picked = dialog.pick_folder().await;
            let _ = this.update(cx, |view, cx| {
                view.is_dialog_open = false;
                if let Some(handle) = picked
                    && view.push_unique_project_path(handle.path())
                {
                    view.start_load_projects(false, false, false, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn remove_project(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy || index >= self.project_paths.len() {
            return;
        }
        self.project_paths.remove(index);
        if self.project_paths.is_empty() {
            self.clear_projects(window, cx);
        } else {
            self.start_load_projects(false, false, false, cx);
        }
    }

    fn clear_projects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_busy {
            return;
        }
        self.project_paths.clear();
        self.files.clear();
        self.visible_file_indices.clear();
        self.secret_file_count = 0;
        self.file_filter_query.clear();
        self.filter_warnings_only = false;
        self.file_filter_input.update(cx, |s, cx| {
            s.set_value("", window, cx);
        });
        self.scan_warnings.clear();
        self.is_warnings_open = false;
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
                    .map(|f| (path_identity_key(&f.full_path), f.is_selected))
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
                                            let key = path_identity_key(&f.full_path);
                                            if let Some(&was) = prev.get(&key) {
                                                f.is_selected = was;
                                            }
                                        }
                                    }
                                    view.secret_file_count =
                                        scan.files.iter().filter(|f| f.has_secrets()).count();
                                    view.files = scan.files;
                                    view.rebuild_visible_files();
                                    view.excluded_file_count = scan.excluded_file_count;
                                    view.scan_warnings = scan.warnings;
                                    if view.scan_warnings.is_empty() {
                                        view.is_warnings_open = false;
                                    }
                                    view.project_kind = scan.project_kind;
                                    view.detection_result = scan
                                        .project_kind
                                        .format_detection(!view.project_paths.is_empty());
                                    view.rebuild_tree();
                                    view.clear_output();
                                    view.has_generated_output = false;
                                    let preview = if view.scan_warnings.is_empty() {
                                        "［生成］を押すと、選択ファイルのプレビューを作成します。".to_string()
                                    } else {
                                        let mut lines = vec![format!(
                                            "読み込み警告 ({} 件):",
                                            view.scan_warnings.len()
                                        )];
                                        lines.extend(view.scan_warnings.iter().take(20).cloned());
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
        self.clear_feedback();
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
                        view.full_output_text = text.clone();
                        view.selected_preview_part = None;
                        view.set_preview_text(text);
                        view.last_document = Some(doc);
                        view.output_parts = parts;
                        view.has_generated_output = true;
                        view.update_statistics();
                        view.persist_settings_background();
                        let tokens = format_number(view.statistics.output_estimated_tokens);
                        view.status_message = if view.output_parts.len() > 1 {
                            format!(
                                "{} ファイルを生成しました（約 {} トークン・保存時 {} 分割）",
                                format_number(selected_count),
                                tokens,
                                view.output_parts.len()
                            )
                        } else {
                            format!(
                                "{} ファイルを生成しました（約 {} トークン）",
                                format_number(selected_count),
                                tokens
                            )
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
        let (text, part_info) = self.active_copy_text();
        cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
        self.status_message = match part_info {
            Some((part, total)) => format!("Part {part}/{total} をクリップボードへコピーしました"),
            None => "クリップボードへコピーしました".to_string(),
        };
        self.show_feedback("コピーしました", false, cx);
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
        #[cfg(windows)]
        if let Some(hwnd) = self.main_hwnd.as_ref() {
            dialog = dialog.set_parent(hwnd);
        }

        let parts = if self.output_parts.is_empty() {
            vec![self.full_output_text.clone()]
        } else {
            self.output_parts.clone()
        };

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

            let _ = this.update(cx, |view, cx| {
                view.clear_feedback();
                view.status_message = "保存中...".to_string();
                cx.notify();
            });

            let (tx, rx) = async_channel::bounded::<Result<String, String>>(1);
            std::thread::Builder::new()
                .name("save-output".into())
                .spawn(move || {
                    let res = save_output_parts(&target_path, &parts)
                        .map_err(|e| format!("保存エラー: {e}"));
                    let _ = tx.send_blocking(res);
                })
                .ok();

            let write_res = rx.recv().await;
            let _ = this.update(cx, |view, cx| {
                view.is_dialog_open = false;
                match write_res {
                    Ok(Ok(msg)) => {
                        if let Some(folder) = output_folder {
                            view.settings.output_folder = folder;
                        }
                        view.persist_settings_background();
                        view.status_message = msg;
                        view.show_feedback("保存しました", false, cx);
                    }
                    Ok(Err(err)) => {
                        view.status_message = err;
                        view.show_feedback("保存失敗", true, cx);
                    }
                    Err(_) => {
                        view.status_message = "保存処理に失敗しました".to_string();
                        view.show_feedback("保存失敗", true, cx);
                    }
                }
            });
        })
        .detach();
    }

    fn select_all_files(&mut self, selected: bool, cx: &mut Context<Self>) {
        if self.is_busy {
            return;
        }
        let exclude_secrets = self.settings.secret_handling == SecretHandling::Exclude;
        let mut changed = false;
        if self.is_file_filter_active() {
            for &idx in &self.visible_file_indices {
                if let Some(file) = self.files.get_mut(idx)
                    && !(exclude_secrets && file.has_secrets())
                    && file.is_selected != selected
                {
                    file.is_selected = selected;
                    changed = true;
                }
            }
        } else {
            for file in &mut self.files {
                if !(exclude_secrets && file.has_secrets()) && file.is_selected != selected {
                    file.is_selected = selected;
                    changed = true;
                }
            }
        }
        if !changed {
            return;
        }
        self.sync_tree_from_files();
        self.mark_output_dirty_with_reason("ファイル選択が変更されました。再生成してください");
        self.update_statistics();
        if self.file_sort_column == FileSortColumn::Selected {
            self.rebuild_visible_files();
        }
        cx.notify();
    }

    fn clear_feedback(&mut self) {
        self.feedback_seq = self.feedback_seq.wrapping_add(1);
        self.feedback_badge = None;
    }

    fn show_feedback(&mut self, label: &'static str, is_error: bool, cx: &mut Context<Self>) {
        self.feedback_seq = self.feedback_seq.wrapping_add(1);
        let seq = self.feedback_seq;
        self.feedback_badge = Some((label, is_error));
        cx.notify();

        if !is_error {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(3)).await;
                let _ = this.update(cx, |view, cx| {
                    if view.feedback_seq == seq {
                        view.feedback_badge = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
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
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.remove_project(idx, window, cx);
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
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.clear_projects(window, cx);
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
                        Icon::new(if self.project_paths.is_empty() {
                            IconName::Folder
                        } else if self.project_kind == ProjectKind::NONE {
                            IconName::Info
                        } else {
                            IconName::CircleCheck
                        })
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
                                        let key_label_expand = row.key.clone();
                                        let key_check = row.key.clone();
                                        let row_is_dir = row.is_dir;
                                        let row_file_index = row.file_index;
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
                                                                this.mark_output_dirty_with_reason(
                                                                    "ファイル選択が変更されました。再生成してください",
                                                                );
                                                                this.update_statistics();
                                                                if this.file_sort_column
                                                                    == FileSortColumn::Selected
                                                                {
                                                                    this.rebuild_visible_files();
                                                                }
                                                                cx.notify();
                                                            }
                                                        },
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .id(("tree-label", idx))
                                                    .flex_1()
                                                    .min_w_0()
                                                    .h_full()
                                                    .cursor_pointer()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(5.0))
                                                    .on_click(cx.listener(
                                                        move |this, ev: &ClickEvent, _, cx| {
                                                            if row_is_dir {
                                                                this.tree_model
                                                                    .toggle_expanded(&key_label_expand);
                                                                this.flat_tree_rows = this
                                                                    .tree_model
                                                                    .flatten_visible();
                                                                cx.notify();
                                                            } else if ev.click_count() >= 2
                                                                && let Some(file_idx) = row_file_index
                                                            {
                                                                this.jump_to_file_in_preview(
                                                                    file_idx, cx,
                                                                );
                                                            }
                                                        },
                                                    ))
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
                                                    ),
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
        let (bg, border, muted_fg, table_head, table_head_fg, muted_bg) = {
            let theme = cx.theme();
            (
                theme.background,
                theme.border,
                theme.muted_foreground,
                theme.table_head,
                theme.table_head_foreground,
                theme.muted.opacity(0.35),
            )
        };
        let total_count = self.files.len();
        let visible_count = self.visible_file_indices.len();
        let secret_file_count = self.secret_file_count;
        let filter_active = self.is_file_filter_active();
        let sort_col = self.file_sort_column;
        let sort_asc = self.file_sort_ascending;
        let sort_marker = |col: FileSortColumn| -> &'static str {
            if sort_col == col {
                if sort_asc { " ▲" } else { " ▼" }
            } else {
                ""
            }
        };

        div()
            .size_full()
            .rounded(px(8.0))
            .bg(bg)
            .border_1()
            .border_color(border)
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(14.0))
                    .py(px(7.0))
                    .border_b_1()
                    .border_color(border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .child("ファイル一覧"),
                            )
                            .when(total_count > 0, |this| {
                                let label = if filter_active {
                                    format!("{visible_count} / {total_count}")
                                } else {
                                    format!("{total_count} 件")
                                };
                                this.child(
                                    div()
                                        .px(px(6.0))
                                        .py(px(1.0))
                                        .rounded(px(10.0))
                                        .bg(muted_bg)
                                        .text_size(px(11.0))
                                        .text_color(muted_fg)
                                        .child(label),
                                )
                            }),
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
                                    .label(if filter_active {
                                        "表示中を選択"
                                    } else {
                                        "すべて選択"
                                    })
                                    .disabled(self.is_busy || visible_count == 0)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.select_all_files(true, cx);
                                    })),
                            )
                            .child(
                                Button::new("btn-clear-sel")
                                    .ghost()
                                    .small()
                                    .label(if filter_active {
                                        "表示中を解除"
                                    } else {
                                        "選択解除"
                                    })
                                    .disabled(self.is_busy || visible_count == 0)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.select_all_files(false, cx);
                                    })),
                            ),
                    ),
            )
            // 絞り込みバー (#5)
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(10.0))
                    .py(px(6.0))
                    .border_b_1()
                    .border_color(border)
                    .bg(muted_bg)
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.file_filter_input)
                                .small()
                                .cleanable(true)
                                .prefix(
                                    Icon::new(IconName::Search)
                                        .with_size(px(13.0))
                                        .text_color(muted_fg),
                                ),
                        ),
                    )
                    .child({
                        let warn_btn_label = if secret_file_count > 0 {
                            format!("警告のみ ({secret_file_count})")
                        } else {
                            "警告のみ".to_string()
                        };
                        let warn_on = self.filter_warnings_only;
                        let btn = Button::new("btn-filter-warnings")
                            .small()
                            .icon(
                                Icon::new(AssetIconName::ShieldAlert)
                                    .with_size(px(13.0))
                                    .text_color(if warn_on {
                                        rgb(0xffffff)
                                    } else {
                                        rgb(0xF57C00)
                                    }),
                            )
                            .label(warn_btn_label)
                            .tooltip("秘密情報候補が検出されたファイルだけを表示します")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.filter_warnings_only = !this.filter_warnings_only;
                                this.rebuild_visible_files();
                                cx.notify();
                            }));
                        if warn_on {
                            btn.primary()
                        } else {
                            btn.outline()
                        }
                    }),
            )
            // 列ヘッダ（クリックでソート可能）
            .child(
                div()
                    .flex_shrink_0()
                    .h(px(30.0))
                    .pl(px(10.0))
                    .pr(px(14.0))
                    .bg(table_head)
                    .border_b_1()
                    .border_color(border)
                    .flex()
                    .items_center()
                    .text_size(px(11.5))
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(table_head_fg)
                    .child(
                        div()
                            .id("sort-col-selected")
                            .w(px(46.0))
                            .flex_shrink_0()
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_sort_column(FileSortColumn::Selected, cx);
                            }))
                            .child(format!("対象{}", sort_marker(FileSortColumn::Selected))),
                    )
                    .child(
                        div()
                            .id("sort-col-path")
                            .flex_1()
                            .min_w_0()
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_sort_column(FileSortColumn::Path, cx);
                            }))
                            .child(format!("相対パス{}", sort_marker(FileSortColumn::Path))),
                    )
                    .child(
                        div()
                            .id("sort-col-lines")
                            .w(px(76.0))
                            .flex_shrink_0()
                            .text_right()
                            .pr(px(8.0))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_sort_column(FileSortColumn::Lines, cx);
                            }))
                            .child(format!("行数{}", sort_marker(FileSortColumn::Lines))),
                    )
                    .child(
                        div()
                            .id("sort-col-warning")
                            .w(px(52.0))
                            .flex_shrink_0()
                            .text_center()
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_sort_column(FileSortColumn::Warning, cx);
                            }))
                            .child(format!("警告{}", sort_marker(FileSortColumn::Warning))),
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
                            visible_count,
                            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                let theme = cx.theme();
                                let exclude_secrets =
                                    this.settings.secret_handling == SecretHandling::Exclude;
                                range
                                    .map(|row_idx| {
                                        let file_idx = this.visible_file_indices[row_idx];
                                        let file = &this.files[file_idx];
                                        let rel = file.display_relative_path();
                                        let rel_tooltip: SharedString = rel.clone().into();
                                        let lines_str = format_number(file.line_count);
                                        let has_secrets = file.has_secrets();
                                        let secret_summary: SharedString =
                                            file.secret_summary().into();
                                        let dimmed = exclude_secrets && has_secrets;

                                        div()
                                            .id(("file-row", file_idx))
                                            .w_full()
                                            .h(px(32.0))
                                            .pl(px(10.0))
                                            .pr(px(14.0))
                                            .border_b_1()
                                            .border_color(theme.table_row_border)
                                            .when(row_idx % 2 == 1, |s| s.bg(theme.table_even))
                                            .hover(|s| s.bg(theme.table_hover))
                                            .when(dimmed, |s| s.opacity(0.45))
                                            .flex()
                                            .items_center()
                                            .child(
                                                div().w(px(46.0)).flex_shrink_0().child(
                                                    Checkbox::new(("file-chk", file_idx))
                                                        .accessibility_label(rel.clone())
                                                        .checked(file.is_selected)
                                                        .disabled(dimmed)
                                                        .on_click(cx.listener(
                                                            move |this, next_checked, _, cx| {
                                                                if this.is_busy {
                                                                    return;
                                                                }
                                                                if let Some(f) =
                                                                    this.files.get_mut(file_idx)
                                                                {
                                                                    f.is_selected = *next_checked;
                                                                    this.sync_tree_from_files();
                                                                    this.mark_output_dirty_with_reason(
                                                                        "ファイル選択が変更されました。再生成してください",
                                                                    );
                                                                    this.update_statistics();
                                                                    if this.file_sort_column
                                                                        == FileSortColumn::Selected
                                                                    {
                                                                        this.rebuild_visible_files();
                                                                    }
                                                                    cx.notify();
                                                                }
                                                            },
                                                        )),
                                                ),
                                            )
                                            .child(
                                                div()
                                                    .id(("file-path", file_idx))
                                                    .flex_1()
                                                    .min_w_0()
                                                    .h_full()
                                                    .flex()
                                                    .items_center()
                                                    .cursor_pointer()
                                                    .tooltip(move |window, cx| {
                                                        Tooltip::new(rel_tooltip.clone())
                                                            .build(window, cx)
                                                    })
                                                    .on_click(cx.listener(
                                                        move |this, ev: &ClickEvent, _, cx| {
                                                            if ev.click_count() >= 2 {
                                                                this.jump_to_file_in_preview(
                                                                    file_idx, cx,
                                                                );
                                                            }
                                                        },
                                                    ))
                                                    .child(
                                                        div()
                                                            .w_full()
                                                            .truncate()
                                                            .text_size(px(12.5))
                                                            .child(rel),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .w(px(76.0))
                                                    .flex_shrink_0()
                                                    .text_right()
                                                    .pr(px(8.0))
                                                    .text_size(px(12.0))
                                                    .text_color(theme.muted_foreground)
                                                    .child(lines_str),
                                            )
                                            .child(
                                                div()
                                                    .w(px(52.0))
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .when(has_secrets, |cell| {
                                                        let summary = secret_summary.clone();
                                                        cell.child(
                                                            div()
                                                                .id(("secret-warn", file_idx))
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

    fn render_settings_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (panel_bg, border_color, muted_fg) = {
            let theme = cx.theme();
            (theme.background, theme.border, theme.muted_foreground)
        };
        let split_on = self.settings.split_output;

        div()
            .id("settings-backdrop")
            .absolute()
            .inset_0()
            .bg(rgba(0x00000040))
            .flex()
            .justify_end()
            .occlude()
            .on_click(cx.listener(|this, _, _, cx| {
                this.close_settings(cx);
            }))
            .child(
                div()
                    .id("settings-drawer")
                    .w(px(420.0))
                    .max_w(px(460.0))
                    .h_full()
                    .bg(panel_bg)
                    .border_l_1()
                    .border_color(border_color)
                    .flex()
                    .flex_col()
                    .occlude()
                    .on_click(|_, _, cx| {
                        cx.stop_propagation();
                    })
                    // ヘッダ
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(px(16.0))
                            .py(px(12.0))
                            .border_b_1()
                            .border_color(border_color)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(Icon::new(IconName::Settings).with_size(px(16.0)))
                                    .child(
                                        div()
                                            .text_size(px(14.5))
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .child("出力・スキャン設定"),
                                    ),
                            )
                            .child(
                                Button::new("btn-close-settings")
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(IconName::Close).with_size(px(14.0)))
                                    .accessibility_label("設定を閉じる")
                                    .tooltip("設定を閉じる (Esc)")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.close_settings(cx);
                                    })),
                            ),
                    )
                    // 本文
                    .child(
                        div()
                            .id("settings-body")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .px(px(16.0))
                            .py(px(14.0))
                            .flex()
                            .flex_col()
                            .gap(px(14.0))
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
                                            .gap(px(4.0))
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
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
                                            .gap(px(4.0))
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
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
                                    .flex_col()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(muted_fg)
                                            .child("出力オプション"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .gap_x(px(14.0))
                                            .gap_y(px(8.0))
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
                                    ),
                            )
                            // 分割保存設定
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.0))
                                    .child(
                                        Checkbox::new("chk-split")
                                            .label("分割して保存")
                                            .tooltip("保存するとき、推定トークン数の上限ごとにファイルを分けます。ファイルの途中では区切りません（1ファイルだけで上限を超えるときを除く）")
                                            .checked(split_on)
                                            .on_click(cx.listener(|this, next, _, cx| {
                                                this.settings.split_output = *next;
                                                this.refresh_output_parts(cx);
                                                this.persist_settings_background();
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .pl(px(22.0))
                                            .child(
                                                div().w(px(130.0)).flex_shrink_0().child(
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
                                    ),
                            )
                            // 追加除外パターン (#4)
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(muted_fg)
                                                    .child("追加除外パターン（1行1件）"),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(6.0))
                                                    .child(
                                                        div()
                                                            .text_size(px(10.5))
                                                            .text_color(muted_fg)
                                                            .child("反映には更新 (F5)"),
                                                    )
                                                    .child(
                                                        Button::new("btn-reload-excludes")
                                                            .outline()
                                                            .small()
                                                            .icon(
                                                                Icon::new(IconName::RefreshCw)
                                                                    .with_size(px(12.0)),
                                                            )
                                                            .label("再読込")
                                                            .tooltip("追加除外パターンを反映してフォルダを再読み込みします (F5)")
                                                            .disabled(!self.can_refresh())
                                                            .on_click(cx.listener(
                                                                |this, _, _, cx| {
                                                                    this.sync_excludes_from_input(cx);
                                                                    this.persist_settings_background();
                                                                    this.refresh(cx);
                                                                },
                                                            )),
                                                    ),
                                            ),
                                    )
                                    .child(Textarea::new(&self.exclude_patterns_input).small()),
                            ),
                    ),
            )
    }

    fn render_warnings_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (panel_bg, border_color, muted_fg, fg) = {
            let theme = cx.theme();
            (
                theme.background,
                theme.border,
                theme.muted_foreground,
                theme.foreground,
            )
        };
        let warning_count = self.scan_warnings.len();

        div()
            .id("warnings-backdrop")
            .absolute()
            .inset_0()
            .bg(rgba(0x00000048))
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .occlude()
            .on_click(cx.listener(|this, _, _, cx| {
                this.is_warnings_open = false;
                cx.notify();
            }))
            .child(
                div()
                    .id("warnings-dialog")
                    .w(px(640.0))
                    .max_w_full()
                    .max_h(px(480.0))
                    .rounded(px(10.0))
                    .bg(panel_bg)
                    .border_1()
                    .border_color(border_color)
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .occlude()
                    .on_click(|_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(px(16.0))
                            .py(px(12.0))
                            .border_b_1()
                            .border_color(border_color)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        Icon::new(AssetIconName::ShieldAlert)
                                            .with_size(px(17.0))
                                            .text_color(rgb(0xF57C00)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(14.5))
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .child(format!("スキャン警告 ({warning_count} 件)")),
                                    ),
                            )
                            .child(
                                Button::new("btn-close-warnings")
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(IconName::Close).with_size(px(14.0)))
                                    .accessibility_label("スキャン警告を閉じる")
                                    .tooltip("閉じる (Esc)")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.is_warnings_open = false;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .id("warnings-list-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p(px(14.0))
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .children(self.scan_warnings.iter().enumerate().map(|(i, w)| {
                                div()
                                    .id(("warn-item", i))
                                    .px(px(10.0))
                                    .py(px(7.0))
                                    .rounded(px(6.0))
                                    .bg(rgba(0xF57C0014))
                                    .border_1()
                                    .border_color(rgba(0xF57C0040))
                                    .text_size(px(12.0))
                                    .text_color(fg)
                                    .child(w.clone())
                            })),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(px(16.0))
                            .py(px(10.0))
                            .border_t_1()
                            .border_color(border_color)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(muted_fg)
                                    .child("巨大ファイル・バイナリ・秘密情報自動除外などの記録"),
                            )
                            .child(
                                Button::new("btn-warnings-ok")
                                    .outline()
                                    .small()
                                    .label("閉じる")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.is_warnings_open = false;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
    }

    fn render_drag_overlay(&self) -> impl IntoElement {
        div()
            .id("drag-drop-overlay")
            .absolute()
            .inset_0()
            .bg(rgba(0x1A237E38))
            .p(px(20.0))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .size_full()
                    .rounded(px(12.0))
                    .bg(rgba(0xffffffe8))
                    .border_2()
                    .border_dashed()
                    .border_color(rgb(0x303F9F))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(10.0))
                    .child(
                        Icon::new(AssetIconName::FolderPlus)
                            .with_size(px(42.0))
                            .text_color(rgb(0x303F9F)),
                    )
                    .child(
                        div()
                            .text_size(px(17.0))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(rgb(0x303F9F))
                            .child("フォルダをドロップして追加"),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(rgb(0x546E7A))
                            .child("複数フォルダの同時ドロップにも対応しています"),
                    ),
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
                this.update_statistics();
                this.persist_settings_background();
                cx.notify();
            }))
    }

    fn render_preview_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (bg, border, muted_fg, fg, muted_bg, mono_font) = {
            let theme = cx.theme();
            (
                theme.background,
                theme.border,
                theme.muted_foreground,
                theme.foreground,
                theme.muted.opacity(0.35),
                theme.mono_font_family.clone(),
            )
        };
        let line_count = self.preview_lines.len();
        let show_part_tabs = self.has_generated_output && self.output_parts.len() > 1;
        let part_count = self.output_parts.len();
        let selected_part = self.selected_preview_part;
        let word_wrap = self.preview_word_wrap;

        let (state_label, state_bg, state_fg) = if self.has_generated_output {
            ("生成済み", rgba(0x2E7D321F), rgb(0x2E7D32))
        } else if self.last_document.is_some() {
            ("要再生成", rgba(0xF57C0024), rgb(0xE65100))
        } else {
            ("未生成", rgba(0x607D8B1F), rgb(0x546E7A))
        };

        div()
            .size_full()
            .rounded(px(8.0))
            .bg(bg)
            .border_1()
            .border_color(border)
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(14.0))
                    .py(px(8.0))
                    .border_b_1()
                    .border_color(border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .child("出力プレビュー"),
                            )
                            .child(
                                div()
                                    .px(px(7.0))
                                    .py(px(1.5))
                                    .rounded(px(10.0))
                                    .bg(state_bg)
                                    .text_size(px(10.5))
                                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                                    .text_color(state_fg)
                                    .child(state_label),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child({
                                let btn = Button::new("btn-preview-wrap")
                                    .small()
                                    .label("折り返し")
                                    .tooltip("長い行をプレビュー幅で折り返して表示します")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.preview_word_wrap = !this.preview_word_wrap;
                                        cx.notify();
                                    }));
                                if word_wrap {
                                    btn.primary()
                                } else {
                                    btn.ghost()
                                }
                            })
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(muted_fg)
                                    .child("UTF-8 / BOMなし"),
                            ),
                    ),
            )
            // 分割パート切替タブバー (#2)
            .when(show_part_tabs, |this| {
                let active_tokens = self.preview_estimated_tokens;
                this.child(
                    div()
                        .flex_shrink_0()
                        .px(px(10.0))
                        .py(px(6.0))
                        .bg(muted_bg)
                        .border_b_1()
                        .border_color(border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap(px(4.0))
                                .child({
                                    let btn = Button::new("part-tab-all")
                                        .small()
                                        .label("全体")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.select_preview_part(None, cx);
                                        }));
                                    if selected_part.is_none() {
                                        btn.primary()
                                    } else {
                                        btn.outline()
                                    }
                                })
                                .children((0..part_count).map(|idx| {
                                    let is_active = selected_part == Some(idx);
                                    let btn = Button::new(("part-tab", idx))
                                        .small()
                                        .label(format!("Part {}/{part_count}", idx + 1))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.select_preview_part(Some(idx), cx);
                                        }));
                                    if is_active {
                                        btn.primary()
                                    } else {
                                        btn.outline()
                                    }
                                })),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.0))
                                .text_color(muted_fg)
                                .child(format!("約 {} tok", format_number(active_tokens))),
                        ),
                )
            })
            .child(if word_wrap {
                let view = cx.entity().clone();
                let wrap_mono = mono_font.clone();
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        list(self.preview_wrap_list.clone(), move |idx, _, cx| {
                            let line = view
                                .read(cx)
                                .preview_lines
                                .get(idx)
                                .cloned()
                                .unwrap_or_default();
                            div()
                                .w_full()
                                .px(px(12.0))
                                .font_family(wrap_mono.clone())
                                .text_size(px(12.0))
                                .line_height(px(19.0))
                                .min_h(px(19.0))
                                .text_color(fg)
                                .whitespace_normal()
                                .child(line)
                                .into_any_element()
                        })
                        .size_full()
                        .py(px(8.0)),
                    )
                    .child(Scrollbar::vertical(&self.preview_wrap_list))
                    .into_any_element()
            } else {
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
                                            cx.processor(
                                                move |this, range: std::ops::Range<usize>, _, cx| {
                                                    let theme = cx.theme();
                                                    range
                                                        .map(|idx| {
                                                            let line =
                                                                this.preview_lines[idx].clone();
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
                                                },
                                            ),
                                        )
                                        .size_full()
                                        .track_scroll(&self.preview_v_scroll),
                                    ),
                            ),
                    )
                    .child(Scrollbar::vertical(&self.preview_v_scroll).viewport_from_layout())
                    .child(Scrollbar::horizontal(&self.preview_h_scroll))
                    .into_any_element()
            })
    }

    fn render_stats_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let s = &self.statistics;
        let has_generated = self.has_generated_output;

        let (token_label, token_value, token_tooltip): (&'static str, String, SharedString) =
            if has_generated {
                (
                    "推定トークン (出力)",
                    format_number(s.output_estimated_tokens),
                    format!(
                        "出力ベース概算: {} トークン（ヘッダ・ツリー・行番号等を含む）\n元ファイル基準: {} トークン",
                        format_number(s.output_estimated_tokens),
                        format_number(s.estimated_tokens)
                    )
                    .into(),
                )
            } else {
                (
                    "推定トークン (元)",
                    format_number(s.estimated_tokens),
                    format!(
                        "元ファイル基準の概算: {} トークン（生成後に出力ベース概算へ更新されます）",
                        format_number(s.estimated_tokens)
                    )
                    .into(),
                )
            };

        let largest_tip: SharedString = format!("最大ファイル: {}", s.largest_file).into();
        let most_lines_tip: SharedString = format!("最多行ファイル: {}", s.most_lines_file).into();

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
            .gap(px(10.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_x(px(10.0))
                    .gap_y(px(4.0))
                    .child(render_stat_cell(
                        "対象ファイル",
                        format_number(s.included_files),
                        theme,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(72.0))
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme.muted_foreground)
                                            .truncate()
                                            .child("除外ファイル"),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child(format_number(s.excluded_files)),
                            ),
                    )
                    .child(render_stat_cell("総行数", format_number(s.total_lines), theme))
                    .child(render_stat_cell(
                        "文字数",
                        format_number(s.total_characters),
                        theme,
                    ))
                    .child(
                        div()
                            .id("stat-estimated-tokens")
                            .flex_1()
                            .min_w(px(92.0))
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .tooltip(move |window, cx| {
                                Tooltip::new(token_tooltip.clone()).build(window, cx)
                            })
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(token_label),
                            )
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child(token_value),
                            ),
                    )
                    .child(render_stat_cell(
                        "出力サイズ (byte)",
                        format_number(s.output_bytes),
                        theme,
                    ))
                    .child(render_stat_cell(
                        "保存ファイル数",
                        format_number(s.output_parts),
                        theme,
                    )),
            )
            .child(
                div()
                    .w(px(200.0))
                    .min_w(px(140.0))
                    .flex_shrink(1.0)
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .id("stat-largest-file")
                            .w_full()
                            .truncate()
                            .text_size(px(11.0))
                            .text_color(theme.muted_foreground)
                            .tooltip(move |window, cx| {
                                Tooltip::new(largest_tip.clone()).build(window, cx)
                            })
                            .child(format!("最大: {}", s.largest_file)),
                    )
                    .child(
                        div()
                            .id("stat-most-lines-file")
                            .w_full()
                            .truncate()
                            .text_size(px(11.0))
                            .text_color(theme.muted_foreground)
                            .tooltip(move |window, cx| {
                                Tooltip::new(most_lines_tip.clone()).build(window, cx)
                            })
                            .child(format!("最多行: {}", s.most_lines_file)),
                    ),
            )
    }

    fn render_action_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let warning_count = self.scan_warnings.len();
        let is_ready_to_copy = self.has_generated_output;
        let generate_label = if !self.has_generated_output && self.last_document.is_some() {
            "再生成"
        } else {
            "生成"
        };
        let copy_label = match self.selected_preview_part {
            Some(idx) if self.has_generated_output && self.output_parts.len() > 1 => {
                format!("Part {} をコピー", idx + 1)
            }
            _ => "コピー".to_string(),
        };

        div()
            .flex_shrink_0()
            .px(px(14.0))
            .py(px(8.0))
            .bg(theme.background)
            .border_b_1()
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
                    .when(warning_count > 0, |this| {
                        this.child(
                            div()
                                .id("btn-scan-warnings")
                                .flex_shrink_0()
                                .cursor_pointer()
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded(px(10.0))
                                .bg(rgba(0xF57C0024))
                                .hover(|s| s.bg(rgba(0xF57C0040)))
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .tooltip(move |window, cx| {
                                    Tooltip::new(format!(
                                        "スキャン警告 {warning_count} 件を確認"
                                    ))
                                    .build(window, cx)
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.is_settings_open = false;
                                    this.is_warnings_open = !this.is_warnings_open;
                                    cx.notify();
                                }))
                                .child(
                                    Icon::new(AssetIconName::ShieldAlert)
                                        .with_size(px(12.0))
                                        .text_color(rgb(0xE65100)),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                        .text_color(rgb(0xE65100))
                                        .child(format!("警告 {warning_count}")),
                                ),
                        )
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
                    .when_some(self.feedback_badge, |this, (label, is_error)| {
                        let (bg, fg) = if is_error {
                            (rgba(0xC628281F), rgb(0xC62828))
                        } else {
                            (rgba(0x2E7D321F), rgb(0x2E7D32))
                        };
                        let icon = if is_error {
                            Icon::new(AssetIconName::ShieldAlert)
                        } else {
                            Icon::new(IconName::CircleCheck)
                        };
                        this.child(
                            div()
                                .id("feedback-badge")
                                .flex_shrink_0()
                                .px(px(8.0))
                                .py(px(2.5))
                                .rounded(px(10.0))
                                .bg(bg)
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .child(icon.with_size(px(13.0)).text_color(fg))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                                        .text_color(fg)
                                        .child(label),
                                ),
                        )
                    })
                    .child(
                        Button::new("btn-settings")
                            .outline()
                            .icon(Icon::new(IconName::Settings).with_size(px(15.0)))
                            .label("設定")
                            .tooltip(format!("出力・スキャン設定を開閉します ({PRIMARY_MOD},)"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_settings(cx);
                            })),
                    )
                    .child({
                        let btn = Button::new("btn-copy")
                            .icon(Icon::new(IconName::Copy).with_size(px(15.0)))
                            .label(copy_label)
                            .tooltip(format!(
                                "表示中の出力をクリップボードへコピーします ({PRIMARY_MOD}Shift+C)"
                            ))
                            .disabled(!self.can_use_output())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.copy_output(cx);
                            }));
                        if is_ready_to_copy {
                            btn.primary()
                        } else {
                            btn.outline()
                        }
                    })
                    .child(
                        Button::new("btn-save")
                            .outline()
                            .icon(Icon::new(AssetIconName::Save).with_size(px(15.0)))
                            .label("保存")
                            .tooltip(format!("生成した出力をファイルへ保存します ({PRIMARY_MOD}S)"))
                            .disabled(self.is_modal_blocking() || !self.can_use_output())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.save_output(cx);
                            })),
                    )
                    .when(self.is_busy, |this| {
                        this.child(
                            Button::new("btn-cancel")
                                .ghost()
                                .label("キャンセル")
                                .tooltip("実行中の処理をキャンセルします (Esc)")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_operation(cx);
                                })),
                        )
                    })
                    .when(!self.is_busy, |this| {
                        let btn = Button::new("btn-generate")
                            .icon(Icon::new(AssetIconName::Package).with_size(px(15.0)))
                            .label(generate_label)
                            .tooltip(format!(
                                "選択したファイルからプロンプトを生成します ({PRIMARY_MOD}Enter)"
                            ))
                            .disabled(!self.can_generate())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.start_generate(cx);
                            }));
                        this.child(if is_ready_to_copy {
                            btn.outline()
                        } else {
                            btn.primary()
                        })
                    }),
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
            .relative()
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(rgb(0xF3F4F8))
            .text_color(theme.foreground)
            .flex()
            .flex_col()
            .on_action(cx.listener(|this, _: &Refresh, _, cx| {
                if !this.is_warnings_open {
                    this.refresh(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Generate, _, cx| {
                if !this.is_warnings_open && !this.is_settings_open {
                    this.start_generate(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CopyOutput, _, cx| {
                if !this.is_warnings_open && !this.is_settings_open {
                    this.copy_output(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SaveOutput, _, cx| {
                if !this.is_warnings_open && !this.is_settings_open {
                    this.save_output(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleSettings, window, cx| {
                if this.is_dialog_open || this.is_text_input_focused(window, cx) {
                    cx.propagate();
                    return;
                }
                this.toggle_settings(cx);
            }))
            .on_action(cx.listener(|this, _: &EscapeAction, window, cx| {
                if this.is_dialog_open || this.is_text_input_focused(window, cx) {
                    cx.propagate();
                    return;
                }
                this.handle_escape(cx);
            }))
            .on_drag_move::<ExternalPaths>(cx.listener(
                |this, ev: &DragMoveEvent<ExternalPaths>, _, cx| {
                    let inside = ev.bounds.contains(&ev.event.position) && !this.is_modal_blocking() && !this.is_settings_open && !this.is_warnings_open;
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
            .child(self.render_action_bar(cx))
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
            .when(self.is_settings_open, |this| {
                this.child(self.render_settings_overlay(cx))
            })
            .when(self.is_warnings_open && !self.scan_warnings.is_empty(), |this| {
                this.child(self.render_warnings_modal(cx))
            })
            .when(self.is_drag_over, |this| {
                this.child(self.render_drag_overlay())
            })
    }
}

fn render_stat_cell(
    label: &'static str,
    value: String,
    theme: &gpui_kit::component::Theme,
) -> impl IntoElement {
    div()
        .flex_1()
        .min_w(px(68.0))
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

const PRIMARY_MOD: &str = if cfg!(target_os = "macos") {
    "⌘"
} else {
    "Ctrl+"
};

fn is_plaintext_banner(line: &str) -> bool {
    line.len() >= 16 && line.bytes().all(|b| b == b'=')
}

fn matches_target_path(rest: &str, target_path: &str) -> bool {
    if rest == target_path {
        return true;
    }
    rest.strip_prefix(target_path)
        .is_some_and(|suffix| suffix.starts_with(" ("))
}

fn matches_file_header(prev_line: Option<&str>, line: &str, target_path: &str) -> bool {
    if let Some(rest) = line.strip_prefix("## File: ") {
        return matches_target_path(rest, target_path);
    }
    if let Some(rest) = line.strip_prefix("FILE: ")
        && prev_line.is_some_and(is_plaintext_banner)
    {
        return matches_target_path(rest, target_path);
    }
    false
}

fn find_file_header_line(lines: &[SharedString], target_path: &str) -> Option<usize> {
    lines.iter().enumerate().position(|(idx, line)| {
        let prev = idx.checked_sub(1).map(|i| lines[i].as_ref());
        matches_file_header(prev, line.as_ref(), target_path)
    })
}

fn find_file_header_line_in_str(text: &str, target_path: &str) -> Option<usize> {
    let mut prev: Option<&str> = None;
    for (idx, line) in text.split('\n').enumerate() {
        if matches_file_header(prev, line, target_path) {
            return Some(idx);
        }
        prev = Some(line);
    }
    None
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_file_header_matches_markdown_and_continuation() {
        let lines: Vec<SharedString> = vec![
            "# Project".into(),
            "## File: src/main.rs".into(),
            "## File: src/lib.rs (part 2/3)".into(),
        ];
        assert_eq!(find_file_header_line(&lines, "src/main.rs"), Some(1));
        assert_eq!(find_file_header_line(&lines, "src/lib.rs"), Some(2));
        assert_eq!(find_file_header_line(&lines, "src/main.rs.bak"), None);
    }

    #[test]
    fn find_file_header_ignores_plaintext_body_false_positives() {
        let text = "intro\nFILE: src/app.rs\n========================================================================\nFILE: src/app.rs\n------------------------------------------------------------------------\nbody";
        assert_eq!(find_file_header_line_in_str(text, "src/app.rs"), Some(3));
    }
}
