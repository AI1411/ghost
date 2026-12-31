use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use super::*;
use crate::domain::ByteCount;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum StorageView {
    #[default]
    Artifacts,
    Projects,
    Changes,
    Project {
        path: PathBuf,
        list_query: Option<String>,
        scroll: usize,
    },
}

pub(crate) struct ProjectRow<'a> {
    pub path: &'a Path,
    pub total: ByteCount,
    pub candidates: ByteCount,
    pub ports: BTreeSet<u16>,
}

impl ProjectRow<'_> {
    pub fn key(&self) -> String {
        format!("project:{}", artifact_key(self.path))
    }
}

fn boundary(item: &ArtifactPresentation) -> Option<&Path> {
    if item.artifact.kind == ArtifactKind::ToolCache {
        return None;
    }
    item.artifact.project_boundary.as_deref()
}

impl RenderSnapshot {
    pub(crate) fn related_project(&self) -> Option<&Listener> {
        let state = &self.interaction;
        if state.tab != AppTab::Ports || matches!(self.ports, Observation::Stale { .. }) {
            return None;
        }
        let mut rows: Vec<_> = self
            .ports
            .value()?
            .iter()
            .filter(|row| state.detail_key.is_some() || state.matches_listener(row))
            .cloned()
            .collect();
        sort_listeners(&mut rows, state.port_sort);
        let key = state.detail_key.as_ref().or(state.selection_key.as_ref());
        let selected = rows
            .iter()
            .find(|row| key.is_none_or(|k| listener_key(row) == *k))?;
        self.artifacts
            .iter()
            .flat_map(|item| &item.related_listeners)
            .find(|row| row.key == selected.key && row.project_boundary.is_some())
    }

    pub(crate) fn storage_scope_count(&self) -> usize {
        match &self.interaction.storage_view {
            StorageView::Changes => self.changes_for_query("").len(),
            StorageView::Project { path, .. } => self
                .artifacts
                .iter()
                .filter(|item| boundary(item) == Some(path.as_path()))
                .count(),
            StorageView::Projects => self
                .artifacts
                .iter()
                .filter_map(boundary)
                .collect::<BTreeSet<_>>()
                .len(),
            _ => self.artifacts.len(),
        }
    }

    pub(crate) fn project_rows(&self) -> Vec<ProjectRow<'_>> {
        let mut groups = BTreeMap::new();
        for item in &self.artifacts {
            if let Some(path) = boundary(item) {
                groups.entry(path).or_insert_with(Vec::new).push(item);
            }
        }
        let query = self.interaction.active_search().to_lowercase();
        let mut rows = groups
            .into_iter()
            .filter(|(path, _)| {
                query.is_empty()
                    || crate::display::sanitize_path_bytes(path)
                        .to_lowercase()
                        .contains(&query)
            })
            .map(|(path, items)| ProjectRow {
                path,
                total: ByteCount::total(items.iter().map(|item| item.artifact.size)),
                candidates: ByteCount::total(
                    items
                        .iter()
                        .filter(|item| cleanup_candidate(&item.artifact))
                        .map(|item| item.artifact.size),
                ),
                ports: items
                    .iter()
                    .flat_map(|item| &item.related_listeners)
                    .map(|listener| listener.key.port)
                    .collect(),
            })
            .collect::<Vec<_>>();
        rows.sort_by_key(|row| std::cmp::Reverse(row.total.lower_bound()));
        rows
    }

    pub(crate) fn visible_artifacts(&self) -> Vec<&ArtifactPresentation> {
        let state = &self.interaction;
        let query = conditions::Query::parse(state.active_search());
        self.artifacts
            .iter()
            .filter(|item| {
                let in_scope = match &state.storage_view {
                    StorageView::Artifacts => true,
                    StorageView::Projects | StorageView::Changes => false,
                    StorageView::Project { path, .. } => boundary(item) == Some(path.as_path()),
                };
                in_scope
                    && artifact_passes_filters(
                        item,
                        &state.storage_kind_filters,
                        &state.storage_state_filters,
                    )
                    && query.matches(item, self.observed_at)
            })
            .collect()
    }
}

impl AppController {
    pub(super) fn change_storage_view(&mut self, view: StorageView) {
        self.interaction.storage_view = view;
        self.interaction.selection_key = None;
        self.interaction.scroll = 0;
        self.interaction.search.clear();
        self.interaction.storage_kind_filters.clear();
        self.interaction.storage_state_filters.clear();
    }

    pub(super) fn toggle_projects(&mut self) -> Vec<AppAction> {
        if self.interaction.tab != AppTab::Storage || self.interaction.detail_key.is_some() {
            return Vec::new();
        }
        let view = match self.interaction.storage_view {
            StorageView::Artifacts => StorageView::Projects,
            _ => StorageView::Artifacts,
        };
        self.change_storage_view(view);
        vec![AppAction::Render(Box::new(self.snapshot()))]
    }

    pub(super) fn open_project(&mut self, key: &str) {
        let snapshot = self.snapshot();
        if let Some(row) = snapshot.project_rows().iter().find(|row| row.key() == key) {
            self.change_storage_view(StorageView::Project {
                path: row.path.to_owned(),
                list_query: Some(self.interaction.search.clone()),
                scroll: self.interaction.scroll,
            });
        }
    }
}
