use std::collections::HashSet;

use crate::models::{ProjectFile, SecretHandling};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriState {
    Checked,
    Unchecked,
    Indeterminate,
}

#[derive(Debug, Clone)]
pub struct TreeNode {
    pub key: String,
    pub name: String,
    pub is_dir: bool,
    pub file_index: Option<usize>,
    pub selection: TriState,
    pub children: Vec<TreeNode>,
}

#[derive(Debug, Clone)]
pub struct FlatTreeRow {
    pub key: String,
    pub name: String,
    pub depth: usize,
    pub is_dir: bool,
    pub is_expanded: bool,
    pub selection: TriState,
    pub file_index: Option<usize>,
}

#[derive(Debug, Default)]
pub struct TreeModel {
    pub roots: Vec<TreeNode>,
    pub expanded: HashSet<String>,
}

impl TreeModel {
    pub fn build(
        root_name: Option<&str>,
        files: &[ProjectFile],
        secret_handling: SecretHandling,
        preserve_expanded: Option<&HashSet<String>>,
    ) -> Self {
        let Some(root_name) = root_name else {
            return Self::default();
        };

        let mut selectable: Vec<(usize, &ProjectFile)> = files
            .iter()
            .enumerate()
            .filter(|(_, f)| secret_handling != SecretHandling::Exclude || !f.has_secrets())
            .collect();

        selectable.sort_by(|(_, a), (_, b)| {
            a.project_name
                .to_ascii_lowercase()
                .cmp(&b.project_name.to_ascii_lowercase())
                .then_with(|| {
                    a.relative_path
                        .to_ascii_lowercase()
                        .cmp(&b.relative_path.to_ascii_lowercase())
                })
        });

        let mut distinct_projects = HashSet::new();
        for (_, f) in &selectable {
            if !f.project_name.is_empty() {
                distinct_projects.insert(f.project_name.to_ascii_lowercase());
            }
        }
        let is_multi_project = distinct_projects.len() > 1;

        let root_key = format!("dir:{root_name}");
        let mut root = TreeNode {
            key: root_key.clone(),
            name: root_name.to_string(),
            is_dir: true,
            file_index: None,
            selection: TriState::Checked,
            children: Vec::new(),
        };

        for (file_idx, file) in selectable {
            let rel = if is_multi_project && !file.project_name.is_empty() {
                format!("{}/{}", file.project_name, file.relative_path)
            } else {
                file.relative_path.clone()
            };
            let normalized = rel.replace('\\', "/");
            let parts: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
            if parts.is_empty() {
                continue;
            }

            let mut current = &mut root;
            for part in &parts[..parts.len() - 1] {
                let child_key = format!("{}/{}", current.key, part);
                let existing_pos = current.children.iter().position(|c| {
                    c.is_dir && c.name.eq_ignore_ascii_case(part)
                });
                let idx = if let Some(pos) = existing_pos {
                    pos
                } else {
                    current.children.push(TreeNode {
                        key: child_key,
                        name: (*part).to_string(),
                        is_dir: true,
                        file_index: None,
                        selection: TriState::Checked,
                        children: Vec::new(),
                    });
                    current.children.len() - 1
                };
                current = &mut current.children[idx];
            }

            let file_name = parts[parts.len() - 1];
            let file_key = format!("file:{}:{file_idx}", current.key);
            current.children.push(TreeNode {
                key: file_key,
                name: file_name.to_string(),
                is_dir: false,
                file_index: Some(file_idx),
                selection: if file.is_selected {
                    TriState::Checked
                } else {
                    TriState::Unchecked
                },
                children: Vec::new(),
            });
        }

        sort_tree_children(&mut root);
        recalculate_node(&mut root, files);

        let mut expanded = HashSet::new();
        expanded.insert(root_key);
        if let Some(prev) = preserve_expanded {
            for k in prev {
                expanded.insert(k.clone());
            }
        }

        Self {
            roots: vec![root],
            expanded,
        }
    }

    pub fn recalculate(&mut self, files: &[ProjectFile]) {
        for root in &mut self.roots {
            recalculate_node(root, files);
        }
    }

    pub fn toggle_expanded(&mut self, key: &str) {
        if !self.expanded.remove(key) {
            self.expanded.insert(key.to_string());
        }
    }

    pub fn toggle_node(&mut self, key: &str, files: &mut [ProjectFile]) -> bool {
        let mut changed = false;
        for root in &mut self.roots {
            if toggle_node_recursive(root, key, files) {
                changed = true;
                break;
            }
        }
        if changed {
            self.recalculate(files);
        }
        changed
    }

    pub fn flatten_visible(&self) -> Vec<FlatTreeRow> {
        let mut rows = Vec::new();
        for root in &self.roots {
            flatten_recursive(root, 0, &self.expanded, &mut rows);
        }
        rows
    }
}

fn sort_tree_children(node: &mut TreeNode) {
    node.children.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    for child in &mut node.children {
        if child.is_dir {
            sort_tree_children(child);
        }
    }
}

fn recalculate_node(node: &mut TreeNode, files: &[ProjectFile]) -> TriState {
    if !node.is_dir {
        let checked = node
            .file_index
            .and_then(|idx| files.get(idx))
            .is_some_and(|f| f.is_selected);
        node.selection = if checked {
            TriState::Checked
        } else {
            TriState::Unchecked
        };
        return node.selection;
    }

    if node.children.is_empty() {
        node.selection = TriState::Checked;
        return node.selection;
    }

    let mut all_selected = true;
    let mut none_selected = true;
    for child in &mut node.children {
        match recalculate_node(child, files) {
            TriState::Checked => {
                none_selected = false;
            }
            TriState::Unchecked => {
                all_selected = false;
            }
            TriState::Indeterminate => {
                all_selected = false;
                none_selected = false;
            }
        }
    }

    node.selection = if all_selected {
        TriState::Checked
    } else if none_selected {
        TriState::Unchecked
    } else {
        TriState::Indeterminate
    };
    node.selection
}

fn toggle_node_recursive(node: &mut TreeNode, target_key: &str, files: &mut [ProjectFile]) -> bool {
    if node.key == target_key {
        let next = node.selection != TriState::Checked;
        set_subtree_selected(node, next, files);
        return true;
    }
    for child in &mut node.children {
        if toggle_node_recursive(child, target_key, files) {
            return true;
        }
    }
    false
}

fn set_subtree_selected(node: &TreeNode, selected: bool, files: &mut [ProjectFile]) {
    if let Some(idx) = node.file_index
        && let Some(file) = files.get_mut(idx)
    {
        file.is_selected = selected;
    }
    for child in &node.children {
        set_subtree_selected(child, selected, files);
    }
}

fn flatten_recursive(
    node: &TreeNode,
    depth: usize,
    expanded: &HashSet<String>,
    out: &mut Vec<FlatTreeRow>,
) {
    let is_expanded = node.is_dir && expanded.contains(&node.key);
    out.push(FlatTreeRow {
        key: node.key.clone(),
        name: node.name.clone(),
        depth,
        is_dir: node.is_dir,
        is_expanded,
        selection: node.selection,
        file_index: node.file_index,
    });
    if is_expanded {
        for child in &node.children {
            flatten_recursive(child, depth + 1, expanded, out);
        }
    }
}

/// テキスト形式のディレクトリツリーを構築します（C# 版 TreeBuilder.BuildText と同一形式）。
pub fn build_tree_text(root_name: &str, files: &[&ProjectFile]) -> String {
    let dummy: Vec<ProjectFile> = files.iter().map(|&f| f.clone()).collect();
    let model = TreeModel::build(Some(root_name), &dummy, SecretHandling::Include, None);
    let Some(root) = model.roots.first() else {
        return format!("{root_name}/");
    };
    let mut out = String::new();
    out.push_str(&root.name);
    out.push_str("/\n");
    append_children(&mut out, root, "");
    out.trim_end().to_string()
}

fn append_children(out: &mut String, node: &TreeNode, prefix: &str) {
    let len = node.children.len();
    for (idx, entry) in node.children.iter().enumerate() {
        let last = idx == len - 1;
        out.push_str(prefix);
        out.push_str(if last { "└─ " } else { "├─ " });
        out.push_str(&entry.name);
        if entry.is_dir {
            out.push('/');
        }
        out.push('\n');
        if entry.is_dir {
            let next_prefix = format!("{prefix}{}", if last { "    " } else { "│  " });
            append_children(out, entry, &next_prefix);
        }
    }
}
