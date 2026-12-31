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
    Project(PathBuf),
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
        self.artifacts
            .iter()
            .filter(|item| {
                let in_scope = match &state.storage_view {
                    StorageView::Artifacts => true,
                    StorageView::Projects => false,
                    StorageView::Project(path) => boundary(item) == Some(path.as_path()),
                };
                in_scope
                    && artifact_passes_filters(
                        item,
                        &state.storage_kind_filters,
                        &state.storage_state_filters,
                    )
                    && artifact_matches_search(item, state.active_search())
            })
            .collect()
    }
}
