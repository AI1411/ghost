mod cleanup_flow;
mod events;
mod input;
mod navigation;
mod process_stop_flow;
pub mod view_model;
#[cfg(test)]
mod tests;

pub use view_model::{
    artifact_key, artifact_matches_search, artifact_passes_filters, detail_capacity, list_capacity,
    listener_key, listener_matches_search, overview_search_rows, ports_list_capacity,
    sort_listeners, storage_list_capacity, ArtifactPresentation, OverviewSearchRow, RenderSnapshot,
};
use view_model::current_artifacts;

use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};

use crate::{
    cleanup::{
        capture_selection, cleanup_candidate, verify_cleanup_selections, CleanupExecutionReport,
        CleanupExecutionStatus, CleanupSelection, CleanupVerificationReport,
    },
    correlation::build_correlation_index,
    disk_worker::DiskWorkerEvent,
    domain::{Artifact, ArtifactKind, ByteCount, Completeness, Listener, Observation},
    overview::{build_overview, OverviewMeasurement},
    platform::MountTable,
    port_detail::port_detail_lines,
    ports_poll::{PortsOutcome, PortsPollController},
    process_stop::{
        capture_stop_target, execute_process_stop, ProcessStopExecutionReport, ProcessStopTarget,
    },
    runtime::{reduce, DiskCompletion, RuntimeEffect, RuntimeEvent, RuntimeState},
    scope::ScanRoot,
    signals::evaluate_artifact_signals,
    storage_detail::storage_detail_lines,
    volume::{measure_volume, VolumeUsage},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppInput {
    Quit,
    Rescan,
    NextTab,
    JumpToPorts,
    StartSearch,
    ToggleFilterMode,
    CycleSort,
    ToggleCleanupSelection,
    OpenCleanupReview,
    OpenProcessStopReview,
    MoveLeft,
    MoveRight,
    ShowDiagnostics,
    ShowHelp,
    Resize,
    OpenTab(AppTab),
    SearchChar(char),
    SearchBackspace,
    MoveUp,
    MoveDown,
    PageUp,
    PageDown,
    Enter,
    Escape,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppTab {
    Overview,
    Storage,
    Ports,
}

impl Default for AppTab {
    fn default() -> Self {
        Self::Overview
    }
}

impl AppTab {
    fn next(self) -> Self {
        match self {
            Self::Overview => Self::Storage,
            Self::Storage => Self::Ports,
            Self::Ports => Self::Overview,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum StorageStateFilter {
    Live,
    Old,
    Large,
    Partial,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StorageSort {
    #[default]
    SizeDescending,
    Oldest,
    Path,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PortSort {
    #[default]
    PortAscending,
    UptimeDescending,
    PidAscending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupReviewFocus {
    Cancel,
    Confirm,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupReviewState {
    pub report: CleanupVerificationReport,
    pub focus: CleanupReviewFocus,
    pub execution: Option<CleanupExecutionReport>,
    pub volume_before_execution: Option<VolumeUsage>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessStopReviewFocus {
    Cancel,
    Confirm,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessStopReviewPhase {
    Confirmation,
    Result(Box<ProcessStopExecutionReport>),
    Unavailable(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessStopReviewState {
    pub target: Option<ProcessStopTarget>,
    pub focus: ProcessStopReviewFocus,
    pub phase: ProcessStopReviewPhase,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InteractionState {
    pub tab: AppTab,
    pub search: String,
    pub search_edit: String,
    pub search_editing: bool,
    pub selected_category: Option<ArtifactKind>,
    pub storage_kind_filters: Vec<ArtifactKind>,
    pub storage_state_filters: Vec<StorageStateFilter>,
    pub storage_sort: StorageSort,
    pub port_sort: PortSort,
    pub filter_modal: bool,
    pub diagnostics_open: bool,
    pub help_open: bool,
    pub overlay_scroll: usize,
    pub selection_key: Option<String>,
    pub scroll: usize,
    pub detail_key: Option<String>,
    pub detail_scroll: usize,
    pub port_key_filter: Option<Vec<String>>,
    pub ports_return: Vec<PortsReturnState>,
    pub cleanup_selections: Vec<CleanupSelection>,
    pub cleanup_review: Option<CleanupReviewState>,
    pub process_stop_review: Option<ProcessStopReviewState>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortsReturnState {
    pub tab: AppTab,
    pub search: String,
    pub selected_category: Option<ArtifactKind>,
    pub storage_kind_filters: Vec<ArtifactKind>,
    pub storage_state_filters: Vec<StorageStateFilter>,
    pub selection_key: Option<String>,
    pub scroll: usize,
    pub detail_key: Option<String>,
    pub detail_scroll: usize,
}

impl InteractionState {
    pub fn active_search(&self) -> &str {
        if self.search_editing {
            &self.search_edit
        } else {
            &self.search
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppAction {
    Render(Box<RenderSnapshot>),
    StartDiskScan { generation: u64 },
    CancelDiskScan { generation: u64 },
    StartPortsScan { request_id: u64 },
    CancelPortsScan { request_id: u64 },
    Stop,
}

type CleanupExecutor =
    fn(&CleanupVerificationReport, Option<&MountTable>, SystemTime) -> CleanupExecutionReport;

type ProcessStopExecutor =
    fn(&ProcessStopTarget, Option<&MountTable>, SystemTime) -> ProcessStopExecutionReport;

fn default_cleanup_executor() -> CleanupExecutor {
    crate::cleanup::execute_cleanup_report
}

fn default_process_stop_executor() -> ProcessStopExecutor {
    execute_process_stop
}

#[derive(Debug)]
pub struct AppController {
    pub runtime: RuntimeState,
    pub ports_scheduler: PortsPollController,
    artifacts_in_generation: Vec<Artifact>,
    volume: Option<VolumeUsage>,
    volume_path: Option<PathBuf>,
    missing_listener: Option<Listener>,
    interaction: InteractionState,
    scan_roots: Vec<ScanRoot>,
    mount_table: Option<MountTable>,
    cleanup_execution: Option<CleanupExecutionReport>,
    cleanup_executor: CleanupExecutor,
    process_stop_executor: ProcessStopExecutor,
    observed_at_override: Option<SystemTime>,
    quitting: bool,
}

impl AppController {
    pub fn new() -> Self {
        Self {
            runtime: RuntimeState::new(),
            ports_scheduler: PortsPollController::new(),
            artifacts_in_generation: Vec::new(),
            volume: None,
            volume_path: None,
            missing_listener: None,
            interaction: InteractionState::default(),
            scan_roots: Vec::new(),
            mount_table: None,
            cleanup_execution: None,
            cleanup_executor: default_cleanup_executor(),
            process_stop_executor: default_process_stop_executor(),
            observed_at_override: None,
            quitting: false,
        }
    }

    pub fn is_search_editing(&self) -> bool {
        self.interaction.search_editing
    }

    pub fn is_filter_modal(&self) -> bool {
        self.interaction.filter_modal
    }

    pub fn is_overlay_open(&self) -> bool {
        self.interaction.diagnostics_open
            || self.interaction.help_open
            || self.interaction.cleanup_review.is_some()
            || self.interaction.process_stop_review.is_some()
    }

    pub fn set_scan_roots(&mut self, roots: Vec<ScanRoot>) {
        self.scan_roots = roots;
    }

    pub fn set_mount_table(&mut self, mount_table: Option<MountTable>) {
        self.mount_table = mount_table;
    }

    pub fn set_volume_path(&mut self, path: PathBuf) {
        self.volume_path = Some(path);
    }

    #[cfg(test)]
    fn set_cleanup_executor(&mut self, executor: CleanupExecutor) {
        self.cleanup_executor = executor;
    }

    #[cfg(test)]
    fn set_process_stop_executor(&mut self, executor: ProcessStopExecutor) {
        self.process_stop_executor = executor;
    }

    pub fn cleanup_execution(&self) -> Option<&CleanupExecutionReport> {
        self.cleanup_execution.as_ref()
    }

    pub fn set_observed_at(&mut self, observed_at: SystemTime) {
        self.observed_at_override = Some(observed_at);
    }


    pub fn startup(&mut self) -> Vec<AppAction> {
        let effects = reduce(&mut self.runtime, RuntimeEvent::Start);
        self.ports_scheduler.scan_started(0);
        let mut actions = vec![AppAction::Render(Box::new(self.snapshot()))];
        actions.extend(effects.into_iter().filter_map(effect_action));
        actions
    }



















    pub fn snapshot(&self) -> RenderSnapshot {
        let artifacts = current_artifacts(&self.runtime, &self.artifacts_in_generation);
        let measurement = match self.runtime.disk.status {
            crate::runtime::DiskScanStatus::NotStarted => OverviewMeasurement::NotStarted,
            crate::runtime::DiskScanStatus::InProgress => OverviewMeasurement::Measuring,
            crate::runtime::DiskScanStatus::Success { .. } => OverviewMeasurement::Complete,
            crate::runtime::DiskScanStatus::Partial { .. } => OverviewMeasurement::Partial,
            crate::runtime::DiskScanStatus::Failure { .. } => OverviewMeasurement::Failure,
        };
        let observed_at = self.observed_at_override.unwrap_or_else(SystemTime::now);
        let overview = build_overview(
            &artifacts,
            &self.runtime.ports,
            measurement,
            self.interaction.selected_category,
            observed_at,
        );
        let current_listeners = match &self.runtime.ports {
            Observation::Success { value, .. } | Observation::Partial { value, .. } => {
                value.as_slice()
            }
            _ => &[],
        };
        let correlation = build_correlation_index(&artifacts, current_listeners);
        let mut presentations: Vec<_> = artifacts
            .into_iter()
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
        if !matches!(
            self.runtime.disk.status,
            crate::runtime::DiskScanStatus::InProgress
        ) {
            presentations.sort_by(|left, right| {
                let path_order = || {
                    left.artifact
                        .path
                        .as_os_str()
                        .as_encoded_bytes()
                        .cmp(right.artifact.path.as_os_str().as_encoded_bytes())
                };
                match self.interaction.storage_sort {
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
        let artifacts = presentations;

        RenderSnapshot {
            interaction: self.interaction.clone(),
            disk: self.runtime.disk.status.clone(),
            disk_target_count: self.runtime.disk.target_count,
            measured_bytes: self.runtime.disk.measured_bytes,
            ports: self.runtime.ports.clone(),
            missing_listener: self.missing_listener.clone(),
            volume: self.volume.clone(),
            overview,
            artifacts,
            scan_roots: self.scan_roots.clone(),
            cleanup_review_stale: self.cleanup_review_stale(),
        }
    }
}

impl Default for AppController {
    fn default() -> Self {
        Self::new()
    }
}


fn effect_action(effect: RuntimeEffect) -> Option<AppAction> {
    match effect {
        RuntimeEffect::StartDiskScan { generation } => {
            Some(AppAction::StartDiskScan { generation })
        }
        RuntimeEffect::CancelDiskScan { generation } => {
            Some(AppAction::CancelDiskScan { generation })
        }
        RuntimeEffect::StartPortsRefresh { request_id } => {
            Some(AppAction::StartPortsScan { request_id })
        }
        RuntimeEffect::CancelPortsRefresh { request_id } => {
            Some(AppAction::CancelPortsScan { request_id })
        }
    }
}

