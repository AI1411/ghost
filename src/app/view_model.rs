use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{
    correlation::build_correlation_index,
    display::sanitize_path_bytes,
    domain::{Artifact, ArtifactKind, ByteCount, Completeness, Listener, Observation},
    overview::{build_overview, category_name, OverviewMeasurement, OverviewModel},
    runtime::RuntimeState,
    scope::ScanRoot,
    signals::{evaluate_artifact_signals, ArtifactSignals},
    volume::VolumeUsage,
};

use super::{InteractionState, PortSort, StorageSort, StorageStateFilter};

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
    pub observed_at: SystemTime,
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
    pub(crate) goal_mounts: Option<crate::platform::MountTable>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PresentationCacheKey {
    artifacts: Vec<Artifact>,
    ports: Observation<Vec<Listener>>,
    measurement: OverviewMeasurement,
    selected_category: Option<ArtifactKind>,
    storage_sort: StorageSort,
    observed_at_seconds: u64,
}

#[derive(Debug, Clone)]
pub(super) struct PresentationCacheEntry {
    key: PresentationCacheKey,
    pub(super) overview: OverviewModel,
    pub(super) artifacts: Vec<ArtifactPresentation>,
}

impl PresentationCacheEntry {
    pub(super) fn matches(
        &self,
        artifacts: &[Artifact],
        ports: &Observation<Vec<Listener>>,
        measurement: OverviewMeasurement,
        selected_category: Option<ArtifactKind>,
        storage_sort: StorageSort,
        observed_at_seconds: u64,
    ) -> bool {
        self.key.artifacts.as_slice() == artifacts
            && self.key.ports == *ports
            && self.key.measurement == measurement
            && self.key.selected_category == selected_category
            && self.key.storage_sort == storage_sort
            && self.key.observed_at_seconds == observed_at_seconds
    }
}

pub(super) fn observed_at_cache_seconds(observed_at: SystemTime) -> u64 {
    observed_at
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

pub(super) fn build_presentation_cache_entry(
    artifacts: &[Artifact],
    ports: &Observation<Vec<Listener>>,
    measurement: OverviewMeasurement,
    selected_category: Option<ArtifactKind>,
    storage_sort: StorageSort,
    observed_at: SystemTime,
) -> PresentationCacheEntry {
    let key = PresentationCacheKey {
        artifacts: artifacts.to_vec(),
        ports: ports.clone(),
        measurement,
        selected_category,
        storage_sort,
        observed_at_seconds: observed_at_cache_seconds(observed_at),
    };
    let overview = build_overview(
        artifacts,
        ports,
        measurement,
        selected_category,
        observed_at,
    );
    let current_listeners = match ports {
        Observation::Success { value, .. } | Observation::Partial { value, .. } => value.as_slice(),
        _ => &[],
    };
    let correlation = build_correlation_index(artifacts, current_listeners);
    let mut presentations: Vec<_> = artifacts
        .iter()
        .cloned()
        .map(|artifact| {
            let live = correlation.is_live(&artifact.path);
            let related_keys = correlation.listeners_for_artifact(&artifact.path);
            let related_listeners = current_listeners
                .iter()
                .filter(|listener| related_keys.iter().any(|key| **key == listener.key))
                .cloned()
                .collect();
            let signals = evaluate_artifact_signals(&artifact, observed_at);
            let size_partial = !matches!(artifact.size, ByteCount::Exact(_));
            let time_partial = artifact.latest_modified.completeness == Completeness::Partial;
            ArtifactPresentation {
                artifact,
                live,
                signals,
                size_partial,
                time_partial,
                related_listeners,
            }
        })
        .collect();
    if measurement != OverviewMeasurement::Measuring {
        presentations.sort_by(|left, right| {
            let path_order = || {
                left.artifact
                    .path
                    .as_os_str()
                    .as_encoded_bytes()
                    .cmp(right.artifact.path.as_os_str().as_encoded_bytes())
            };
            match storage_sort {
                StorageSort::SizeDescending => right
                    .artifact
                    .size
                    .lower_bound()
                    .cmp(&left.artifact.size.lower_bound())
                    .then_with(path_order),
                StorageSort::Oldest => match (
                    left.artifact.latest_modified.value,
                    right.artifact.latest_modified.value,
                ) {
                    (Some(left_time), Some(right_time)) => {
                        left_time.cmp(&right_time).then_with(path_order)
                    }
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => path_order(),
                },
                StorageSort::Path => path_order(),
            }
        });
    }
    PresentationCacheEntry {
        key,
        overview,
        artifacts: presentations,
    }
}

pub(super) fn current_artifacts_ref<'a>(
    runtime: &'a RuntimeState,
    in_generation: &'a [Artifact],
) -> &'a [Artifact] {
    match &runtime.disk.status {
        crate::runtime::DiskScanStatus::Success { artifacts, .. }
        | crate::runtime::DiskScanStatus::Partial { artifacts, .. } => artifacts.as_slice(),
        crate::runtime::DiskScanStatus::InProgress => in_generation,
        _ => &[],
    }
}

pub(super) fn current_artifacts(
    runtime: &RuntimeState,
    in_generation: &[Artifact],
) -> Vec<Artifact> {
    current_artifacts_ref(runtime, in_generation).to_vec()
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
    // Three global lines, four list headers, selection context and footer.
    viewport_height.saturating_sub(11).max(1)
}
pub fn storage_list_capacity(viewport_height: usize) -> usize {
    viewport_height.saturating_sub(12).max(1)
}
pub fn detail_capacity(viewport_height: usize) -> usize {
    viewport_height.saturating_sub(5).max(1)
}
