mod breakdown;
pub use breakdown::Breakdown;
mod cleanup_flow;
pub(crate) mod comparison;
mod conditions;
mod events;
pub(crate) mod goal;
mod input;
mod navigation;
mod port_history;
mod process_stop_flow;
mod projects;
pub use projects::StorageView;
mod search_filter;
#[cfg(test)]
mod tests;
pub mod view_model;

pub use view_model::{
    artifact_key, artifact_matches_search, artifact_passes_filters, detail_capacity, list_capacity,
    listener_key, listener_matches_search, overview_search_rows, ports_list_capacity,
    sort_listeners, storage_list_capacity, ArtifactPresentation, OverviewSearchRow, RenderSnapshot,
};
use view_model::{
    build_presentation_cache_entry, current_artifacts, current_artifacts_ref,
    observed_at_cache_seconds, PresentationCacheEntry,
};

use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    time::SystemTime,
};

use crate::{
    cleanup::{
        capture_selection, cleanup_candidate, verify_cleanup_selections, CleanupExecutionReport,
        CleanupExecutionStatus, CleanupSelection, CleanupVerificationReport,
    },
    disk_worker::DiskWorkerEvent,
    domain::{Artifact, ArtifactKind, Listener, Observation},
    overview::OverviewMeasurement,
    platform::MountTable,
    port_detail::port_detail_lines,
    ports_poll::{PortsOutcome, PortsPollController},
    process_stop::{
        capture_stop_target, execute_process_stop, ProcessStopExecutionReport, ProcessStopTarget,
    },
    runtime::{reduce, DiskCompletion, RuntimeEffect, RuntimeEvent, RuntimeState},
    scope::ScanRoot,
    storage_detail::storage_detail_lines,
    volume::{measure_volume, VolumeUsage},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppInput {
    Quit,
    Rescan,
    NextTab,
    JumpToPorts,
    ShowPortHistory,
    StartSearch,
    ResetFilters,
    ToggleFilterMode,
    CycleSort,
    ToggleProjects,
    ShowGoal,
    SetBaseline,
    ClearBaseline,
    ToggleChanges,
    ToggleCleanupSelection,
    ShowSelected,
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
    Home,
    End,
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
    pub baseline: Option<std::sync::Arc<comparison::Baseline>>,
    pub storage_view: StorageView,
    pub storage_sort: StorageSort,
    pub goal: Option<goal::Goal>,
    pub port_sort: PortSort,
    pub filter_modal: bool,
    pub diagnostics_open: bool,
    pub help_open: bool,
    pub history_open: bool,
    pub port_history: std::sync::Arc<std::collections::VecDeque<String>>,
    pub overlay_scroll: usize,
    pub selection_key: Option<String>,
    pub scroll: usize,
    pub detail_key: Option<String>,
    pub detail_scroll: usize,
    pub exact_port: Option<u16>,
    pub port_key_filter: Option<Vec<String>>,
    pub ports_return: Vec<PortsReturnState>,
    pub cleanup_selections: Vec<CleanupSelection>,
    pub selected_cursor: Option<usize>,
    pub breakdown: Option<Breakdown>,
    pub cleanup_review: Option<CleanupReviewState>,
    pub process_stop_review: Option<ProcessStopReviewState>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortsReturnState {
    pub storage_view: StorageView,
    pub exact_port: Option<u16>,
    pub port_key_filter: Option<Vec<String>>,
    pub listener: Option<Listener>,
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
    pub fn matches_listener(&self, listener: &Listener) -> bool {
        self.exact_port.is_none_or(|port| listener.key.port == port)
            && self
                .port_key_filter
                .as_ref()
                .is_none_or(|filter| filter.contains(&listener_key(listener)))
            && listener_matches_search(listener, self.active_search())
    }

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
    history: port_history::History,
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
    presentation_cache: RefCell<Option<PresentationCacheEntry>>,
    quitting: bool,
}

impl AppController {
    pub fn new() -> Self {
        Self {
            runtime: RuntimeState::new(),
            history: port_history::History::default(),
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
            presentation_cache: RefCell::new(None),
            quitting: false,
        }
    }

    pub fn is_search_editing(&self) -> bool {
        self.interaction.search_editing
            || self
                .interaction
                .goal
                .as_ref()
                .is_some_and(|goal| goal.editing)
    }

    pub fn is_filter_modal(&self) -> bool {
        self.interaction.filter_modal
    }

    pub fn is_overlay_open(&self) -> bool {
        self.interaction.diagnostics_open
            || self.interaction.help_open
            || self.interaction.history_open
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
        let artifacts = current_artifacts_ref(&self.runtime, &self.artifacts_in_generation);
        let measurement = match self.runtime.disk.status {
            crate::runtime::DiskScanStatus::NotStarted => OverviewMeasurement::NotStarted,
            crate::runtime::DiskScanStatus::InProgress => OverviewMeasurement::Measuring,
            crate::runtime::DiskScanStatus::Success { .. } => OverviewMeasurement::Complete,
            crate::runtime::DiskScanStatus::Partial { .. } => OverviewMeasurement::Partial,
            crate::runtime::DiskScanStatus::Failure { .. } => OverviewMeasurement::Failure,
        };
        let observed_at = self.observed_at_override.unwrap_or_else(SystemTime::now);
        let observed_at_seconds = observed_at_cache_seconds(observed_at);
        let cache_hit = self
            .presentation_cache
            .borrow()
            .as_ref()
            .is_some_and(|entry| {
                entry.matches(
                    artifacts,
                    &self.runtime.ports,
                    measurement,
                    self.interaction.selected_category,
                    self.interaction.storage_sort,
                    observed_at_seconds,
                )
            });
        if !cache_hit {
            let entry = build_presentation_cache_entry(
                artifacts,
                &self.runtime.ports,
                measurement,
                self.interaction.selected_category,
                self.interaction.storage_sort,
                observed_at,
            );
            *self.presentation_cache.borrow_mut() = Some(entry);
        }
        let cache = self.presentation_cache.borrow();
        let entry = cache.as_ref().expect("presentation cache initialized");

        RenderSnapshot {
            observed_at,
            interaction: self.interaction.clone(),
            disk: self.runtime.disk.status.clone(),
            disk_target_count: self.runtime.disk.target_count,
            measured_bytes: self.runtime.disk.measured_bytes,
            ports: self.runtime.ports.clone(),
            missing_listener: self.missing_listener.clone(),
            volume: self.volume.clone(),
            overview: entry.overview.clone(),
            artifacts: entry.artifacts.clone(),
            scan_roots: self.scan_roots.clone(),
            cleanup_review_stale: self.cleanup_review_stale(),
            goal_mounts: self
                .interaction
                .goal
                .as_ref()
                .and(self.mount_table.as_ref())
                .cloned(),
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
