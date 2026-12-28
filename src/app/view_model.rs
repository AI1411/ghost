use std::path::Path;

use crate::{
    display::sanitize_path_bytes,
    domain::{Artifact, ArtifactKind, ByteCount, Listener, Observation},
    overview::{category_name, OverviewModel},
    runtime::RuntimeState,
    scope::ScanRoot,
    signals::ArtifactSignals,
    volume::VolumeUsage,
};

use super::{InteractionState, PortSort, StorageStateFilter};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactPresentation {
    pub artifact: Artifact,
    pub live: bool,
    pub signals: ArtifactSignals,
    pub size_partial: bool,
    pub time_partial: bool,
    pub related_listeners: Vec<Listener>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverviewSearchRow {
    Artifact(String),
    Listener(String),
}

impl OverviewSearchRow {
    pub fn key(&self) -> &str {
        match self {
            Self::Artifact(key) | Self::Listener(key) => key,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderSnapshot {
    pub interaction: InteractionState,
    pub disk: crate::runtime::DiskScanStatus,
    pub disk_target_count: usize,
    pub measured_bytes: ByteCount,
    pub ports: Observation<Vec<Listener>>,
    pub missing_listener: Option<Listener>,
    pub volume: Option<VolumeUsage>,
    pub overview: OverviewModel,
    pub artifacts: Vec<ArtifactPresentation>,
    pub scan_roots: Vec<ScanRoot>,
    pub cleanup_review_stale: bool,
}

pub(super) fn current_artifacts(
    runtime: &RuntimeState,
    in_generation: &[Artifact],
) -> Vec<Artifact> {
    match &runtime.disk.status {
        crate::runtime::DiskScanStatus::Success { artifacts, .. }
        | crate::runtime::DiskScanStatus::Partial { artifacts, .. } => artifacts.clone(),
        crate::runtime::DiskScanStatus::InProgress => in_generation.to_vec(),
        _ => Vec::new(),
    }
}
pub fn artifact_passes_filters(
    item: &ArtifactPresentation,
    kinds: &[ArtifactKind],
    states: &[StorageStateFilter],
) -> bool {
    let kind_matches = kinds.is_empty() || kinds.contains(&item.artifact.kind);
    let state_matches = states.is_empty()
        || states.iter().any(|state| match state {
            StorageStateFilter::Live => item.live,
            StorageStateFilter::Old => item.signals.old.is_some(),
            StorageStateFilter::Large => item.signals.large.is_some(),
            StorageStateFilter::Partial => item.size_partial || item.time_partial,
        });
    kind_matches && state_matches
}
pub fn sort_listeners(listeners: &mut [Listener], sort: PortSort) {
    listeners.sort_by(|left, right| match sort {
        PortSort::PortAscending => left.key.cmp(&right.key),
        PortSort::UptimeDescending => match (left.started_at.value, right.started_at.value) {
            (Some(left_time), Some(right_time)) => left_time
                .cmp(&right_time)
                .then_with(|| left.key.cmp(&right.key)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => left.key.cmp(&right.key),
        },
        PortSort::PidAscending => left
            .key
            .pid
            .cmp(&right.key.pid)
            .then_with(|| left.key.cmp(&right.key)),
    });
}
pub fn overview_search_rows(snapshot: &RenderSnapshot) -> Vec<OverviewSearchRow> {
    let query = snapshot.interaction.active_search();
    if query.is_empty() {
        return Vec::new();
    }
    let mut rows = snapshot
        .artifacts
        .iter()
        .filter(|item| artifact_matches_search(item, query))
        .map(|item| OverviewSearchRow::Artifact(artifact_key(&item.artifact.path)))
        .collect::<Vec<_>>();
    let mut listeners = snapshot
        .ports
        .value()
        .map(|listeners| listeners.to_vec())
        .unwrap_or_default();
    sort_listeners(&mut listeners, snapshot.interaction.port_sort);
    rows.extend(
        listeners
            .iter()
            .filter(|listener| listener_matches_search(listener, query))
            .map(|listener| OverviewSearchRow::Listener(listener_key(listener))),
    );
    rows
}
pub fn artifact_matches_search(item: &ArtifactPresentation, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let query = query.to_lowercase();
    let mut values = vec![
        sanitize_path_bytes(&item.artifact.path),
        category_name(item.artifact.kind).to_string(),
    ];
    for listener in &item.related_listeners {
        if let Some(name) = &listener.process_name {
            values.push(name.clone());
        }
        values.push(listener.key.pid.to_string());
        values.push(listener.key.port.to_string());
    }
    values
        .iter()
        .any(|value| value.to_lowercase().contains(&query))
}
pub fn listener_matches_search(listener: &Listener, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let query = query.to_lowercase();
    let mut values = vec![
        listener.key.address.to_string(),
        listener.key.port.to_string(),
        listener.key.pid.to_string(),
    ];
    if let Some(name) = &listener.process_name {
        values.push(name.clone());
    }
    values
        .iter()
        .any(|value| value.to_lowercase().contains(&query))
}
pub fn listener_key(listener: &Listener) -> String {
    let key = &listener.key;
    format!(
        "{}|{}|{:?}|{}|{}|{}",
        key.pid,
        key.start_token,
        key.address_family,
        key.address,
        key.scope_id.unwrap_or(0),
        key.port
    )
}
pub fn artifact_key(path: &Path) -> String {
    path.as_os_str()
        .as_encoded_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
pub fn list_capacity(viewport_height: usize) -> usize {
    viewport_height.saturating_sub(7).max(1)
}
pub fn ports_list_capacity(viewport_height: usize) -> usize {
    viewport_height.saturating_sub(8).max(1)
}
pub fn storage_list_capacity(viewport_height: usize) -> usize {
    viewport_height.saturating_sub(12).max(1)
}
pub fn detail_capacity(viewport_height: usize) -> usize {
    viewport_height.saturating_sub(5).max(1)
}
