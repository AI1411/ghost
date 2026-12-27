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
    display::sanitize_path_bytes,
    domain::{Artifact, ArtifactKind, ByteCount, Completeness, Listener, Observation},
    overview::{build_overview, category_name, OverviewMeasurement, OverviewModel},
    platform::MountTable,
    port_detail::port_detail_lines,
    ports_poll::{PortsOutcome, PortsPollController},
    process_stop::{
        capture_stop_target, execute_process_stop, ProcessStopExecutionReport, ProcessStopTarget,
    },
    runtime::{reduce, DiskCompletion, RuntimeEffect, RuntimeEvent, RuntimeState},
    scope::ScanRoot,
    signals::{evaluate_artifact_signals, ArtifactSignals},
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

    fn switch_tab(&mut self, tab: AppTab) {
        self.interaction.tab = tab;
        self.interaction.selected_category = None;
        self.interaction.storage_kind_filters.clear();
        self.interaction.storage_state_filters.clear();
        self.interaction.filter_modal = false;
        self.interaction.diagnostics_open = false;
        self.interaction.help_open = false;
        self.interaction.cleanup_review = None;
        self.interaction.process_stop_review = None;
        self.interaction.overlay_scroll = 0;
        self.interaction.selection_key = None;
        self.interaction.scroll = 0;
        self.interaction.detail_key = None;
        self.interaction.detail_scroll = 0;
        self.interaction.port_key_filter = None;
        self.interaction.ports_return.clear();
        self.missing_listener = None;
        if self.interaction.tab == AppTab::Ports {
            self.interaction.selection_key = self.current_port_keys().first().cloned();
        }
    }

    pub fn startup(&mut self) -> Vec<AppAction> {
        let effects = reduce(&mut self.runtime, RuntimeEvent::Start);
        self.ports_scheduler.scan_started(0);
        let mut actions = vec![AppAction::Render(Box::new(self.snapshot()))];
        actions.extend(effects.into_iter().filter_map(effect_action));
        actions
    }

    pub fn handle_input(
        &mut self,
        input: AppInput,
        now_ms: u64,
        viewport_height: usize,
        viewport_width: usize,
    ) -> Vec<AppAction> {
        if self.interaction.process_stop_review.is_some()
            && !matches!(input, AppInput::Quit | AppInput::Resize)
        {
            return self.handle_process_stop_review_input(input, viewport_height, viewport_width);
        }
        if self.interaction.cleanup_review.is_some()
            && !matches!(input, AppInput::Quit | AppInput::Resize)
        {
            return self.handle_cleanup_review_input(
                input,
                now_ms,
                viewport_height,
                viewport_width,
            );
        }
        if (self.interaction.diagnostics_open || self.interaction.help_open)
            && input == AppInput::Enter
        {
            return Vec::new();
        }
        match input {
            AppInput::Quit => {
                self.quitting = true;
                let mut actions = vec![
                    AppAction::CancelDiskScan {
                        generation: self.runtime.disk_generation,
                    },
                    AppAction::CancelPortsScan {
                        request_id: self.runtime.ports_request,
                    },
                    AppAction::Stop,
                ];
                actions.retain(|action| {
                    !matches!(action, AppAction::CancelDiskScan { generation: 0 })
                        && !matches!(action, AppAction::CancelPortsScan { request_id: 0 })
                });
                actions
            }
            AppInput::Rescan => {
                if self.interaction.tab == AppTab::Ports {
                    if let Some(selected_key) = self.interaction.selection_key.as_ref() {
                        if let Some(selected) = self
                            .runtime
                            .ports
                            .value()
                            .and_then(|listeners| {
                                listeners
                                    .iter()
                                    .find(|listener| listener_key(listener) == *selected_key)
                            })
                            .cloned()
                        {
                            self.missing_listener = Some(selected);
                        }
                    }
                }
                let mut actions = self.start_remeasurement(now_ms);
                actions.push(AppAction::Render(Box::new(self.snapshot())));
                actions
            }
            AppInput::NextTab => {
                let next = self.interaction.tab.next();
                self.switch_tab(next);
                vec![AppAction::Render(Box::new(self.snapshot()))]
            }
            AppInput::OpenTab(tab) => {
                self.switch_tab(tab);
                vec![AppAction::Render(Box::new(self.snapshot()))]
            }
            AppInput::StartSearch => {
                self.interaction.search_editing = true;
                self.interaction.search_edit = self.interaction.search.clone();
                vec![AppAction::Render(Box::new(self.snapshot()))]
            }
            AppInput::JumpToPorts => {
                if matches!(self.interaction.tab, AppTab::Overview | AppTab::Storage)
                    && !matches!(self.runtime.ports, Observation::Stale { .. })
                {
                    let related = self.current_related_port_keys();
                    if !related.is_empty() {
                        self.interaction.ports_return.push(PortsReturnState {
                            tab: self.interaction.tab,
                            search: self.interaction.search.clone(),
                            selected_category: self.interaction.selected_category,
                            storage_kind_filters: self.interaction.storage_kind_filters.clone(),
                            storage_state_filters: self.interaction.storage_state_filters.clone(),
                            selection_key: self.interaction.selection_key.clone(),
                            scroll: self.interaction.scroll,
                            detail_key: self.interaction.detail_key.clone(),
                            detail_scroll: self.interaction.detail_scroll,
                        });
                        self.interaction.tab = AppTab::Ports;
                        self.interaction.search.clear();
                        self.interaction.search_edit.clear();
                        self.interaction.search_editing = false;
                        self.interaction.detail_key = None;
                        self.interaction.detail_scroll = 0;
                        self.missing_listener = None;
                        if related.len() == 1 {
                            self.interaction.port_key_filter = None;
                            self.interaction.selection_key = Some(related[0].clone());
                            let keys = self.current_port_keys();
                            self.interaction.scroll =
                                keys.iter().position(|key| key == &related[0]).unwrap_or(0);
                        } else {
                            self.interaction.port_key_filter = Some(related);
                            let keys = self.current_port_keys();
                            self.interaction.selection_key = keys.first().cloned();
                            self.interaction.scroll = 0;
                        }
                        return vec![AppAction::Render(Box::new(self.snapshot()))];
                    }
                }
                Vec::new()
            }
            AppInput::ToggleCleanupSelection => {
                if self.interaction.tab != AppTab::Storage
                    || self.interaction.filter_modal
                    || self.interaction.detail_key.is_some()
                    || self.is_overlay_open()
                {
                    return Vec::new();
                }
                let Some(artifact) = self.selected_storage_artifact() else {
                    return Vec::new();
                };
                if !cleanup_candidate(&artifact) {
                    return Vec::new();
                }
                if let Some(index) = self
                    .interaction
                    .cleanup_selections
                    .iter()
                    .position(|selection| selection.path == artifact.path)
                {
                    self.interaction.cleanup_selections.remove(index);
                } else {
                    let selected_at = self.observed_at_override.unwrap_or_else(SystemTime::now);
                    self.interaction
                        .cleanup_selections
                        .push(capture_selection(&artifact, selected_at));
                }
                vec![AppAction::Render(Box::new(self.snapshot()))]
            }
            AppInput::OpenCleanupReview => {
                if self.interaction.cleanup_selections.is_empty() || self.is_overlay_open() {
                    return Vec::new();
                }
                self.interaction.cleanup_review = Some(CleanupReviewState {
                    report: self.verify_cleanup(),
                    focus: CleanupReviewFocus::Cancel,
                    execution: None,
                    volume_before_execution: None,
                });
                self.interaction.overlay_scroll = 0;
                vec![AppAction::Render(Box::new(self.snapshot()))]
            }
            AppInput::OpenProcessStopReview => {
                if self.interaction.tab != AppTab::Ports || self.is_overlay_open() {
                    return Vec::new();
                }
                let selected_at = self.observed_at_override.unwrap_or_else(SystemTime::now);
                let state = match self
                    .selected_port_listener()
                    .map(|listener| capture_stop_target(&listener, selected_at))
                {
                    Some(Ok(target)) => ProcessStopReviewState {
                        target: Some(target),
                        focus: ProcessStopReviewFocus::Cancel,
                        phase: ProcessStopReviewPhase::Confirmation,
                    },
                    Some(Err(error)) => ProcessStopReviewState {
                        target: None,
                        focus: ProcessStopReviewFocus::Cancel,
                        phase: ProcessStopReviewPhase::Unavailable(error.message()),
                    },
                    None => return Vec::new(),
                };
                self.interaction.process_stop_review = Some(state);
                self.interaction.overlay_scroll = 0;
                vec![AppAction::Render(Box::new(self.snapshot()))]
            }
            AppInput::MoveLeft | AppInput::MoveRight => Vec::new(),
            AppInput::ShowDiagnostics => {
                self.interaction.diagnostics_open = !self.interaction.diagnostics_open;
                self.interaction.help_open = false;
                self.interaction.overlay_scroll = 0;
                vec![AppAction::Render(Box::new(self.snapshot()))]
            }
            AppInput::ShowHelp => {
                self.interaction.help_open = !self.interaction.help_open;
                self.interaction.diagnostics_open = false;
                self.interaction.overlay_scroll = 0;
                vec![AppAction::Render(Box::new(self.snapshot()))]
            }
            AppInput::ToggleFilterMode => {
                if self.interaction.tab != AppTab::Storage || self.interaction.detail_key.is_some()
                {
                    return Vec::new();
                }
                self.interaction.filter_modal = !self.interaction.filter_modal;
                vec![AppAction::Render(Box::new(self.snapshot()))]
            }
            AppInput::CycleSort => {
                match self.interaction.tab {
                    AppTab::Storage => {
                        self.interaction.storage_sort = match self.interaction.storage_sort {
                            StorageSort::SizeDescending => StorageSort::Oldest,
                            StorageSort::Oldest => StorageSort::Path,
                            StorageSort::Path => StorageSort::SizeDescending,
                        };
                        let keys = self.current_storage_keys();
                        if let Some(selected) = self.interaction.selection_key.as_ref() {
                            if let Some(index) = keys.iter().position(|key| key == selected) {
                                self.interaction.scroll = index;
                            }
                        }
                    }
                    AppTab::Ports => {
                        self.interaction.port_sort = match self.interaction.port_sort {
                            PortSort::PortAscending => PortSort::UptimeDescending,
                            PortSort::UptimeDescending => PortSort::PidAscending,
                            PortSort::PidAscending => PortSort::PortAscending,
                        };
                        let keys = self.current_port_keys();
                        if let Some(selected) = self.interaction.selection_key.as_ref() {
                            if let Some(index) = keys.iter().position(|key| key == selected) {
                                self.interaction.scroll = index;
                            }
                        }
                    }
                    AppTab::Overview => return Vec::new(),
                }
                vec![AppAction::Render(Box::new(self.snapshot()))]
            }
            AppInput::SearchChar(character) => {
                if self.interaction.filter_modal {
                    match character {
                        '1' => toggle_filter_value(
                            &mut self.interaction.storage_kind_filters,
                            ArtifactKind::Dependencies,
                        ),
                        '2' => toggle_filter_value(
                            &mut self.interaction.storage_kind_filters,
                            ArtifactKind::BuildOutput,
                        ),
                        '3' => toggle_filter_value(
                            &mut self.interaction.storage_kind_filters,
                            ArtifactKind::ToolCache,
                        ),
                        '4' => toggle_filter_value(
                            &mut self.interaction.storage_state_filters,
                            StorageStateFilter::Live,
                        ),
                        '5' => toggle_filter_value(
                            &mut self.interaction.storage_state_filters,
                            StorageStateFilter::Old,
                        ),
                        '6' => toggle_filter_value(
                            &mut self.interaction.storage_state_filters,
                            StorageStateFilter::Large,
                        ),
                        '7' => toggle_filter_value(
                            &mut self.interaction.storage_state_filters,
                            StorageStateFilter::Partial,
                        ),
                        _ => {}
                    }
                    self.align_selection_scroll();
                    return vec![AppAction::Render(Box::new(self.snapshot()))];
                }
                if !self.interaction.search_editing {
                    return Vec::new();
                }
                self.interaction.search_edit.push(character);
                vec![AppAction::Render(Box::new(self.snapshot()))]
            }
            AppInput::SearchBackspace => {
                if !self.interaction.search_editing {
                    return Vec::new();
                }
                self.interaction.search_edit.pop();
                vec![AppAction::Render(Box::new(self.snapshot()))]
            }
            AppInput::MoveUp | AppInput::MoveDown => {
                if self.is_overlay_open() {
                    let max_scroll = self.overlay_max_scroll(viewport_height, viewport_width);
                    self.interaction.overlay_scroll = if input == AppInput::MoveDown {
                        (self.interaction.overlay_scroll + 1).min(max_scroll)
                    } else {
                        self.interaction.overlay_scroll.saturating_sub(1)
                    };
                    return vec![AppAction::Render(Box::new(self.snapshot()))];
                }
                if self.interaction.detail_key.is_some() {
                    let max_scroll = self.detail_max_scroll(viewport_height, viewport_width);
                    self.interaction.detail_scroll = if input == AppInput::MoveDown {
                        (self.interaction.detail_scroll + 1).min(max_scroll)
                    } else {
                        self.interaction.detail_scroll.saturating_sub(1)
                    };
                    return vec![AppAction::Render(Box::new(self.snapshot()))];
                }
                if self.interaction.tab == AppTab::Overview {
                    let snapshot = self.snapshot();
                    if !self.interaction.active_search().is_empty() {
                        let rows = overview_search_rows(&snapshot);
                        if rows.is_empty() {
                            return Vec::new();
                        }
                        let current = self
                            .interaction
                            .selection_key
                            .as_ref()
                            .and_then(|key| rows.iter().position(|row| row.key() == key))
                            .or(Some(0));
                        let next = match (input, current) {
                            (AppInput::MoveDown, Some(index)) => (index + 1).min(rows.len() - 1),
                            (AppInput::MoveUp, Some(index)) => index.saturating_sub(1),
                            _ => unreachable!(),
                        };
                        self.interaction.selection_key = Some(rows[next].key().to_string());
                        let visible_rows = list_capacity(viewport_height);
                        if next < self.interaction.scroll {
                            self.interaction.scroll = next;
                        } else if next >= self.interaction.scroll + visible_rows {
                            self.interaction.scroll = next + 1 - visible_rows;
                        }
                    } else {
                        let overview = snapshot.overview;
                        let current = overview
                            .categories
                            .iter()
                            .position(|category| category.kind == overview.selected_category)
                            .unwrap_or(0);
                        let next = if input == AppInput::MoveDown {
                            (current + 1).min(overview.categories.len() - 1)
                        } else {
                            current.saturating_sub(1)
                        };
                        self.interaction.selected_category = Some(overview.categories[next].kind);
                    }
                } else if matches!(self.interaction.tab, AppTab::Storage | AppTab::Ports) {
                    let keys = if self.interaction.tab == AppTab::Storage {
                        self.current_storage_keys()
                    } else {
                        self.current_port_keys()
                    };
                    if keys.is_empty() {
                        return Vec::new();
                    }
                    let current = self
                        .interaction
                        .selection_key
                        .as_ref()
                        .and_then(|key| keys.iter().position(|visible| visible == key))
                        .or(Some(0));
                    let next = match (input, current) {
                        (AppInput::MoveDown, Some(index)) => (index + 1).min(keys.len() - 1),
                        (AppInput::MoveUp, Some(index)) => index.saturating_sub(1),
                        _ => unreachable!(),
                    };
                    self.interaction.selection_key = Some(keys[next].clone());
                    let visible_rows = if self.interaction.tab == AppTab::Storage {
                        storage_list_capacity(viewport_height)
                    } else {
                        ports_list_capacity(viewport_height)
                    };
                    if next < self.interaction.scroll {
                        self.interaction.scroll = next;
                    } else if next >= self.interaction.scroll + visible_rows {
                        self.interaction.scroll = next + 1 - visible_rows;
                    }
                } else {
                    let max_scroll = self.current_list_len().saturating_sub(1);
                    self.interaction.scroll = if input == AppInput::MoveDown {
                        (self.interaction.scroll + 1).min(max_scroll)
                    } else {
                        self.interaction.scroll.saturating_sub(1)
                    };
                }
                vec![AppAction::Render(Box::new(self.snapshot()))]
            }
            AppInput::PageUp | AppInput::PageDown => {
                if self.is_overlay_open() {
                    let page = detail_capacity(viewport_height);
                    let max_scroll = self.overlay_max_scroll(viewport_height, viewport_width);
                    self.interaction.overlay_scroll = if input == AppInput::PageDown {
                        (self.interaction.overlay_scroll + page).min(max_scroll)
                    } else {
                        self.interaction.overlay_scroll.saturating_sub(page)
                    };
                    return vec![AppAction::Render(Box::new(self.snapshot()))];
                }
                if self.interaction.tab == AppTab::Overview {
                    return Vec::new();
                }
                if self.interaction.detail_key.is_some() {
                    let page = detail_capacity(viewport_height);
                    let max_scroll = self.detail_max_scroll(viewport_height, viewport_width);
                    self.interaction.detail_scroll = if input == AppInput::PageDown {
                        (self.interaction.detail_scroll + page).min(max_scroll)
                    } else {
                        self.interaction.detail_scroll.saturating_sub(page)
                    };
                    return vec![AppAction::Render(Box::new(self.snapshot()))];
                }
                let page = if self.interaction.tab == AppTab::Storage {
                    storage_list_capacity(viewport_height)
                } else {
                    ports_list_capacity(viewport_height)
                };
                if matches!(self.interaction.tab, AppTab::Storage | AppTab::Ports) {
                    let keys = if self.interaction.tab == AppTab::Storage {
                        self.current_storage_keys()
                    } else {
                        self.current_port_keys()
                    };
                    if keys.is_empty() {
                        return Vec::new();
                    }
                    let current = self
                        .interaction
                        .selection_key
                        .as_ref()
                        .and_then(|key| keys.iter().position(|visible| visible == key))
                        .unwrap_or_else(|| self.interaction.scroll.min(keys.len() - 1));
                    let next = if input == AppInput::PageDown {
                        (current + page).min(keys.len() - 1)
                    } else {
                        current.saturating_sub(page)
                    };
                    self.interaction.selection_key = Some(keys[next].clone());
                    let visible_rows = if self.interaction.tab == AppTab::Storage {
                        storage_list_capacity(viewport_height)
                    } else {
                        ports_list_capacity(viewport_height)
                    };
                    if self.interaction.tab == AppTab::Ports || next < self.interaction.scroll {
                        self.interaction.scroll = next;
                    } else if next >= self.interaction.scroll + visible_rows {
                        self.interaction.scroll = next + 1 - visible_rows;
                    }
                } else {
                    let max_scroll = self.current_list_len().saturating_sub(1);
                    self.interaction.scroll = if input == AppInput::PageDown {
                        (self.interaction.scroll + page).min(max_scroll)
                    } else {
                        self.interaction.scroll.saturating_sub(page)
                    };
                }
                vec![AppAction::Render(Box::new(self.snapshot()))]
            }
            AppInput::Enter => {
                if self.interaction.filter_modal {
                    self.interaction.filter_modal = false;
                    return vec![AppAction::Render(Box::new(self.snapshot()))];
                }
                if self.interaction.search_editing {
                    self.interaction.search = self.interaction.search_edit.clone();
                    self.interaction.search_editing = false;
                    self.interaction.search_edit.clear();
                    self.interaction.selection_key = None;
                    self.interaction.scroll = 0;
                    return vec![AppAction::Render(Box::new(self.snapshot()))];
                }
                if self.interaction.tab == AppTab::Overview {
                    let snapshot = self.snapshot();
                    if !self.interaction.active_search().is_empty() {
                        let rows = overview_search_rows(&snapshot);
                        let selected = self
                            .interaction
                            .selection_key
                            .as_ref()
                            .and_then(|key| rows.iter().find(|row| row.key() == key))
                            .or_else(|| rows.first());
                        let Some(selected) = selected else {
                            return Vec::new();
                        };
                        self.interaction.ports_return.push(PortsReturnState {
                            tab: self.interaction.tab,
                            search: self.interaction.search.clone(),
                            selected_category: self.interaction.selected_category,
                            storage_kind_filters: self.interaction.storage_kind_filters.clone(),
                            storage_state_filters: self.interaction.storage_state_filters.clone(),
                            selection_key: self.interaction.selection_key.clone(),
                            scroll: self.interaction.scroll,
                            detail_key: self.interaction.detail_key.clone(),
                            detail_scroll: self.interaction.detail_scroll,
                        });
                        match selected {
                            OverviewSearchRow::Artifact(key) => {
                                self.interaction.tab = AppTab::Storage;
                                self.interaction.storage_kind_filters.clear();
                                self.interaction.storage_state_filters.clear();
                                self.interaction.filter_modal = false;
                                self.interaction.selection_key = Some(key.clone());
                                self.interaction.detail_key = Some(key.clone());
                            }
                            OverviewSearchRow::Listener(key) => {
                                self.interaction.tab = AppTab::Ports;
                                self.interaction.port_key_filter = None;
                                self.interaction.selection_key = Some(key.clone());
                                self.interaction.detail_key = Some(key.clone());
                            }
                        }
                        self.interaction.scroll = 0;
                        self.interaction.detail_scroll = 0;
                        return vec![AppAction::Render(Box::new(self.snapshot()))];
                    }
                    let selected = snapshot.overview.selected_category;
                    self.interaction.tab = AppTab::Storage;
                    self.interaction.storage_kind_filters = vec![selected];
                    self.interaction.selection_key = None;
                    self.interaction.scroll = 0;
                    self.interaction.detail_key = None;
                    self.interaction.detail_scroll = 0;
                } else if self.interaction.tab == AppTab::Ports
                    && self.interaction.detail_key.is_none()
                {
                    let keys = self.current_port_keys();
                    let selected = match self.interaction.selection_key.as_ref() {
                        Some(key) if keys.contains(key) => Some(key.clone()),
                        Some(_) => None,
                        None => keys.first().cloned(),
                    };
                    let Some(selected) = selected else {
                        return Vec::new();
                    };
                    self.interaction.selection_key = Some(selected.clone());
                    self.interaction.detail_key = Some(selected);
                    self.interaction.detail_scroll = 0;
                } else if self.interaction.tab == AppTab::Storage
                    && self.interaction.detail_key.is_none()
                {
                    let keys = self.current_storage_keys();
                    let selected = match self.interaction.selection_key.as_ref() {
                        Some(key) if keys.contains(key) => Some(key.clone()),
                        Some(_) => None,
                        None => keys.first().cloned(),
                    };
                    let Some(selected) = selected else {
                        return Vec::new();
                    };
                    self.interaction.detail_key = Some(selected);
                    self.interaction.detail_scroll = 0;
                } else {
                    return Vec::new();
                }
                vec![AppAction::Render(Box::new(self.snapshot()))]
            }
            AppInput::Escape => {
                if self.interaction.filter_modal {
                    self.interaction.filter_modal = false;
                    return vec![AppAction::Render(Box::new(self.snapshot()))];
                }
                if self.interaction.diagnostics_open || self.interaction.help_open {
                    self.interaction.diagnostics_open = false;
                    self.interaction.help_open = false;
                    self.interaction.overlay_scroll = 0;
                    return vec![AppAction::Render(Box::new(self.snapshot()))];
                }
                if self.interaction.search_editing {
                    self.interaction.search_editing = false;
                    self.interaction.search_edit.clear();
                    return vec![AppAction::Render(Box::new(self.snapshot()))];
                }
                if self.interaction.detail_key.take().is_some() {
                    self.interaction.detail_scroll = 0;
                    return vec![AppAction::Render(Box::new(self.snapshot()))];
                }
                let should_restore =
                    self.interaction
                        .ports_return
                        .last()
                        .is_some_and(|return_state| {
                            self.interaction.search.is_empty()
                                || self.interaction.search == return_state.search
                        });
                if should_restore {
                    if let Some(return_state) = self.interaction.ports_return.pop() {
                        self.interaction.tab = return_state.tab;
                        self.interaction.search = return_state.search;
                        self.interaction.selected_category = return_state.selected_category;
                        self.interaction.storage_kind_filters = return_state.storage_kind_filters;
                        self.interaction.storage_state_filters = return_state.storage_state_filters;
                        self.interaction.selection_key = return_state.selection_key;
                        self.interaction.scroll = return_state.scroll;
                        self.interaction.detail_key = return_state.detail_key;
                        self.interaction.detail_scroll = return_state.detail_scroll;
                        self.interaction.port_key_filter = None;
                        self.missing_listener = None;
                        return vec![AppAction::Render(Box::new(self.snapshot()))];
                    }
                }
                if !self.interaction.search.is_empty() {
                    self.interaction.search.clear();
                    self.interaction.selection_key = None;
                    self.interaction.scroll = 0;
                    return vec![AppAction::Render(Box::new(self.snapshot()))];
                }
                Vec::new()
            }
            AppInput::Resize => {
                self.align_selection_scroll();
                vec![AppAction::Render(Box::new(self.snapshot()))]
            }
            AppInput::Other => Vec::new(),
        }
    }

    pub fn handle_disk_event(&mut self, event: DiskWorkerEvent) -> Vec<AppAction> {
        let is_completion = matches!(event, DiskWorkerEvent::Completed { .. });
        let runtime_event = match event {
            DiskWorkerEvent::Progress {
                generation,
                target_count,
                measured_bytes,
            } => Some(RuntimeEvent::DiskProgress {
                generation,
                target_count,
                measured_bytes,
            }),
            DiskWorkerEvent::Artifact {
                generation,
                artifact,
            } => {
                if generation == self.runtime.disk_generation {
                    self.artifacts_in_generation.push(artifact);
                }
                None
            }
            DiskWorkerEvent::Volume { generation, usage } => {
                if generation == self.runtime.disk_generation {
                    self.volume = Some(usage);
                }
                None
            }
            DiskWorkerEvent::Completed {
                generation,
                completion,
            } => {
                if generation != self.runtime.disk_generation {
                    None
                } else {
                    let artifacts = std::mem::take(&mut self.artifacts_in_generation);
                    if !matches!(
                        &completion,
                        crate::disk_worker::DiskWorkerCompletion::Failure { .. }
                    ) {
                        for selection in &mut self.interaction.cleanup_selections {
                            if let Some(artifact) = artifacts
                                .iter()
                                .find(|artifact| artifact.path == selection.path)
                            {
                                selection.size_at_selection = artifact.size;
                                selection.latest_modified_at_selection =
                                    artifact.latest_modified.clone();
                            }
                        }
                    }
                    if matches!(
                        &completion,
                        crate::disk_worker::DiskWorkerCompletion::Success
                    ) {
                        let present = artifacts
                            .iter()
                            .map(|artifact| artifact.path.as_path())
                            .collect::<std::collections::HashSet<_>>();
                        self.interaction
                            .cleanup_selections
                            .retain(|selection| present.contains(selection.path.as_path()));
                    }
                    let completion = match completion {
                        crate::disk_worker::DiskWorkerCompletion::Success => {
                            DiskCompletion::Success { artifacts }
                        }
                        crate::disk_worker::DiskWorkerCompletion::Partial { issues } => {
                            DiskCompletion::Partial { artifacts, issues }
                        }
                        crate::disk_worker::DiskWorkerCompletion::Failure { issues } => {
                            DiskCompletion::Failure { issues }
                        }
                    };
                    Some(RuntimeEvent::DiskCompleted {
                        generation,
                        completion,
                        observed_at: SystemTime::now(),
                    })
                }
            }
        };

        if let Some(event) = runtime_event {
            reduce(&mut self.runtime, event);
        }
        if is_completion && self.interaction.tab == AppTab::Storage {
            let keys = self.current_storage_keys();
            if let Some(selected) = self.interaction.selection_key.as_ref() {
                if let Some(index) = keys.iter().position(|key| key == selected) {
                    self.interaction.scroll = index;
                }
            }
        }
        vec![AppAction::Render(Box::new(self.snapshot()))]
    }

    pub fn handle_ports_result(
        &mut self,
        request_id: u64,
        outcome: PortsOutcome,
        observed_at: SystemTime,
    ) -> Vec<AppAction> {
        if request_id == self.runtime.ports_request {
            self.ports_scheduler.complete_scan();
        }
        if self.interaction.tab == AppTab::Ports {
            if let Some(selected_key) = self.interaction.selection_key.as_ref() {
                let next_listeners = match &outcome {
                    PortsOutcome::Success { listeners }
                    | PortsOutcome::Partial { listeners, .. } => Some(listeners),
                    PortsOutcome::Failure { .. } => None,
                };
                if let Some(next_listeners) = next_listeners {
                    if next_listeners
                        .iter()
                        .any(|listener| listener_key(listener) == *selected_key)
                    {
                        self.missing_listener = None;
                    } else if let Some(previous) = self
                        .runtime
                        .ports
                        .value()
                        .and_then(|listeners| {
                            listeners
                                .iter()
                                .find(|listener| listener_key(listener) == *selected_key)
                        })
                        .cloned()
                    {
                        self.missing_listener = Some(previous);
                    }
                }
            }
        }
        reduce(
            &mut self.runtime,
            RuntimeEvent::PortsCompleted {
                request_id,
                outcome,
                observed_at,
            },
        );
        vec![AppAction::Render(Box::new(self.snapshot()))]
    }

    pub fn handle_tick(&mut self, now_ms: u64) -> Vec<AppAction> {
        if self.quitting {
            return Vec::new();
        }
        if self.ports_scheduler.poll(now_ms).is_some() {
            return vec![AppAction::StartPortsScan {
                request_id: self.runtime.ports_request,
            }];
        }
        Vec::new()
    }

    fn verify_cleanup(&self) -> CleanupVerificationReport {
        verify_cleanup_selections(
            &self.interaction.cleanup_selections,
            &self.runtime.ports,
            self.mount_table.as_ref(),
            self.observed_at_override.unwrap_or_else(SystemTime::now),
        )
    }

    fn cleanup_review_stale(&self) -> bool {
        self.interaction
            .cleanup_review
            .as_ref()
            .is_some_and(|review| {
                review.report.is_stale_for(
                    &self.interaction.cleanup_selections,
                    &self.runtime.ports,
                    self.mount_table.as_ref(),
                )
            })
    }

    fn handle_process_stop_review_input(
        &mut self,
        input: AppInput,
        viewport_height: usize,
        viewport_width: usize,
    ) -> Vec<AppAction> {
        if self.interaction.process_stop_review.is_none() {
            return Vec::new();
        }
        match input {
            AppInput::MoveLeft | AppInput::MoveRight => {
                if let Some(review) = self.interaction.process_stop_review.as_mut() {
                    if matches!(review.phase, ProcessStopReviewPhase::Confirmation) {
                        review.focus = match review.focus {
                            ProcessStopReviewFocus::Cancel => ProcessStopReviewFocus::Confirm,
                            ProcessStopReviewFocus::Confirm => ProcessStopReviewFocus::Cancel,
                        };
                    }
                }
            }
            AppInput::MoveUp | AppInput::MoveDown => {
                let max_scroll = self.overlay_max_scroll(viewport_height, viewport_width);
                self.interaction.overlay_scroll = if input == AppInput::MoveDown {
                    (self.interaction.overlay_scroll + 1).min(max_scroll)
                } else {
                    self.interaction.overlay_scroll.saturating_sub(1)
                };
            }
            AppInput::PageUp | AppInput::PageDown => {
                let page = detail_capacity(viewport_height);
                let max_scroll = self.overlay_max_scroll(viewport_height, viewport_width);
                self.interaction.overlay_scroll = if input == AppInput::PageDown {
                    (self.interaction.overlay_scroll + page).min(max_scroll)
                } else {
                    self.interaction.overlay_scroll.saturating_sub(page)
                };
            }
            AppInput::Enter => {
                let Some(review) = self.interaction.process_stop_review.as_ref() else {
                    return Vec::new();
                };
                match &review.phase {
                    ProcessStopReviewPhase::Unavailable(_) | ProcessStopReviewPhase::Result(_) => {
                        self.interaction.process_stop_review = None;
                        self.interaction.overlay_scroll = 0;
                    }
                    ProcessStopReviewPhase::Confirmation => {
                        if review.focus == ProcessStopReviewFocus::Cancel {
                            self.interaction.process_stop_review = None;
                            self.interaction.overlay_scroll = 0;
                        } else if let Some(target) = review.target.clone() {
                            let report = (self.process_stop_executor)(
                                &target,
                                self.mount_table.as_ref(),
                                self.observed_at_override.unwrap_or_else(SystemTime::now),
                            );
                            if let Some(review) = self.interaction.process_stop_review.as_mut() {
                                review.phase = ProcessStopReviewPhase::Result(Box::new(report));
                                review.focus = ProcessStopReviewFocus::Cancel;
                            }
                            self.interaction.overlay_scroll = 0;
                        }
                    }
                }
            }
            AppInput::Escape => {
                self.interaction.process_stop_review = None;
                self.interaction.overlay_scroll = 0;
            }
            _ => return Vec::new(),
        }
        vec![AppAction::Render(Box::new(self.snapshot()))]
    }

    fn start_remeasurement(&mut self, now_ms: u64) -> Vec<AppAction> {
        self.artifacts_in_generation.clear();
        self.volume = None;
        self.ports_scheduler.scan_started(now_ms);
        reduce(&mut self.runtime, RuntimeEvent::RescanRequested)
            .into_iter()
            .filter_map(effect_action)
            .collect()
    }

    fn handle_cleanup_review_input(
        &mut self,
        input: AppInput,
        now_ms: u64,
        viewport_height: usize,
        viewport_width: usize,
    ) -> Vec<AppAction> {
        if self.interaction.cleanup_review.is_none() {
            return Vec::new();
        }
        if self
            .interaction
            .cleanup_review
            .as_ref()
            .is_some_and(|review| review.execution.is_some())
        {
            match input {
                AppInput::MoveUp | AppInput::MoveDown => {
                    let max_scroll = self.overlay_max_scroll(viewport_height, viewport_width);
                    self.interaction.overlay_scroll = if input == AppInput::MoveDown {
                        (self.interaction.overlay_scroll + 1).min(max_scroll)
                    } else {
                        self.interaction.overlay_scroll.saturating_sub(1)
                    };
                }
                AppInput::PageUp | AppInput::PageDown => {
                    let page = detail_capacity(viewport_height);
                    let max_scroll = self.overlay_max_scroll(viewport_height, viewport_width);
                    self.interaction.overlay_scroll = if input == AppInput::PageDown {
                        (self.interaction.overlay_scroll + page).min(max_scroll)
                    } else {
                        self.interaction.overlay_scroll.saturating_sub(page)
                    };
                }
                AppInput::Enter | AppInput::Escape => {
                    self.interaction.cleanup_review = None;
                    self.interaction.overlay_scroll = 0;
                }
                _ => return Vec::new(),
            }
            return vec![AppAction::Render(Box::new(self.snapshot()))];
        }
        match input {
            AppInput::OpenCleanupReview => {
                let report = self.verify_cleanup();
                if let Some(review) = self.interaction.cleanup_review.as_mut() {
                    review.report = report;
                    review.focus = CleanupReviewFocus::Cancel;
                }
                self.interaction.overlay_scroll = 0;
            }
            AppInput::MoveLeft | AppInput::MoveRight => {
                if let Some(review) = self.interaction.cleanup_review.as_mut() {
                    review.focus = match review.focus {
                        CleanupReviewFocus::Cancel => CleanupReviewFocus::Confirm,
                        CleanupReviewFocus::Confirm => CleanupReviewFocus::Cancel,
                    };
                }
            }
            AppInput::MoveUp | AppInput::MoveDown => {
                let max_scroll = self.overlay_max_scroll(viewport_height, viewport_width);
                self.interaction.overlay_scroll = if input == AppInput::MoveDown {
                    (self.interaction.overlay_scroll + 1).min(max_scroll)
                } else {
                    self.interaction.overlay_scroll.saturating_sub(1)
                };
            }
            AppInput::PageUp | AppInput::PageDown => {
                let page = detail_capacity(viewport_height);
                let max_scroll = self.overlay_max_scroll(viewport_height, viewport_width);
                self.interaction.overlay_scroll = if input == AppInput::PageDown {
                    (self.interaction.overlay_scroll + page).min(max_scroll)
                } else {
                    self.interaction.overlay_scroll.saturating_sub(page)
                };
            }
            AppInput::Enter => {
                let focus = self
                    .interaction
                    .cleanup_review
                    .as_ref()
                    .map(|review| review.focus);
                if focus == Some(CleanupReviewFocus::Cancel) {
                    self.interaction.cleanup_review = None;
                    self.interaction.overlay_scroll = 0;
                } else {
                    let report = self
                        .interaction
                        .cleanup_review
                        .as_ref()
                        .map(|review| review.report.clone());
                    if let Some(report) = report {
                        if !self.cleanup_review_stale() && report.movable_count() > 0 {
                            let volume_before_execution = self
                                .volume_path
                                .as_deref()
                                .and_then(|path| measure_volume(path).ok())
                                .or_else(|| self.volume.clone());
                            let execution = (self.cleanup_executor)(
                                &report,
                                self.mount_table.as_ref(),
                                self.observed_at_override.unwrap_or_else(SystemTime::now),
                            );
                            let moved_paths: Vec<&Path> = execution
                                .items
                                .iter()
                                .filter(|item| {
                                    matches!(item.status, CleanupExecutionStatus::Moved { .. })
                                })
                                .map(|item| item.selection.path.as_path())
                                .collect();
                            self.interaction.cleanup_selections.retain(|selection| {
                                !moved_paths.contains(&selection.path.as_path())
                            });
                            self.cleanup_execution = Some(execution.clone());
                            if let Some(review) = self.interaction.cleanup_review.as_mut() {
                                review.execution = Some(execution);
                                review.volume_before_execution = volume_before_execution;
                                review.focus = CleanupReviewFocus::Cancel;
                            }
                            self.interaction.overlay_scroll = 0;
                            let mut actions = self.start_remeasurement(now_ms);
                            actions.push(AppAction::Render(Box::new(self.snapshot())));
                            return actions;
                        }
                    }
                }
            }
            AppInput::Escape => {
                self.interaction.cleanup_review = None;
                self.interaction.overlay_scroll = 0;
            }
            _ => return Vec::new(),
        }
        vec![AppAction::Render(Box::new(self.snapshot()))]
    }

    fn overlay_max_scroll(&self, viewport_height: usize, viewport_width: usize) -> usize {
        let snapshot = self.snapshot();
        let line_count = if self.interaction.process_stop_review.is_some() {
            crate::ui::process_stop_review_text_lines(&snapshot, viewport_width).len()
        } else if self.interaction.cleanup_review.is_some() {
            crate::ui::cleanup_review_text_lines(&snapshot, viewport_width).len()
        } else if self.interaction.diagnostics_open {
            crate::ui::diagnostic_text_lines(&snapshot, viewport_width).len()
        } else if self.interaction.help_open {
            crate::ui::help_text_lines().len()
        } else {
            0
        };
        line_count.saturating_sub(detail_capacity(viewport_height))
    }

    fn detail_max_scroll(&self, viewport_height: usize, viewport_width: usize) -> usize {
        let snapshot = self.snapshot();
        let line_count = self
            .interaction
            .detail_key
            .as_ref()
            .map(|key| {
                if self.interaction.tab == AppTab::Ports {
                    snapshot
                        .ports
                        .value()
                        .and_then(|listeners| {
                            listeners
                                .iter()
                                .find(|listener| listener_key(listener) == *key)
                                .or(snapshot
                                    .missing_listener
                                    .as_ref()
                                    .filter(|listener| listener_key(listener) == *key))
                        })
                        .map(|listener| {
                            port_detail_lines(listener, &snapshot.artifacts, viewport_width).len()
                                + usize::from(
                                    snapshot
                                        .missing_listener
                                        .as_ref()
                                        .is_some_and(|missing| listener_key(missing) == *key),
                                )
                        })
                        .unwrap_or(1)
                } else {
                    snapshot
                        .artifacts
                        .iter()
                        .find(|artifact| artifact_key(&artifact.artifact.path) == *key)
                        .map(|artifact| storage_detail_lines(artifact, viewport_width).len())
                        .unwrap_or(1)
                }
            })
            .unwrap_or(1);
        line_count.saturating_sub(detail_capacity(viewport_height))
    }

    fn current_related_port_keys(&self) -> Vec<String> {
        let snapshot = self.snapshot();
        let mut keys = Vec::new();
        let artifacts: Vec<_> = match self.interaction.tab {
            AppTab::Overview => {
                let selected_search_artifact = if self.interaction.active_search().is_empty() {
                    None
                } else {
                    self.interaction.selection_key.as_ref().filter(|key| {
                        snapshot
                            .artifacts
                            .iter()
                            .any(|item| artifact_key(&item.artifact.path) == **key)
                    })
                };
                snapshot
                    .artifacts
                    .iter()
                    .filter(|item| {
                        selected_search_artifact
                            .is_some_and(|key| artifact_key(&item.artifact.path) == *key)
                            || (selected_search_artifact.is_none()
                                && snapshot
                                    .overview
                                    .selected_largest()
                                    .is_some_and(|largest| item.artifact.path == largest.path))
                    })
                    .collect()
            }
            AppTab::Storage => {
                let visible = snapshot
                    .artifacts
                    .iter()
                    .filter(|item| {
                        artifact_passes_filters(
                            item,
                            &self.interaction.storage_kind_filters,
                            &self.interaction.storage_state_filters,
                        ) && artifact_matches_search(item, self.interaction.active_search())
                    })
                    .collect::<Vec<_>>();
                let selected_key = self
                    .interaction
                    .detail_key
                    .as_ref()
                    .or(self.interaction.selection_key.as_ref())
                    .cloned()
                    .or_else(|| {
                        visible
                            .first()
                            .map(|item| artifact_key(&item.artifact.path))
                    });
                visible
                    .into_iter()
                    .filter(|item| {
                        selected_key
                            .as_ref()
                            .is_some_and(|key| artifact_key(&item.artifact.path) == *key)
                    })
                    .collect()
            }
            AppTab::Ports => Vec::new(),
        };
        for artifact in artifacts {
            for listener in &artifact.related_listeners {
                let key = listener_key(listener);
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
        }
        keys
    }

    fn current_port_keys(&self) -> Vec<String> {
        let mut listeners = self
            .runtime
            .ports
            .value()
            .map(|listeners| listeners.to_vec())
            .unwrap_or_default();
        sort_listeners(&mut listeners, self.interaction.port_sort);
        let mut keys = listeners
            .iter()
            .filter(|listener| {
                self.interaction
                    .port_key_filter
                    .as_ref()
                    .is_none_or(|filter| filter.contains(&listener_key(listener)))
                    && listener_matches_search(listener, self.interaction.active_search())
            })
            .map(listener_key)
            .collect::<Vec<_>>();
        if let Some(missing) = &self.missing_listener {
            keys.push(listener_key(missing));
        }
        keys
    }

    fn selected_port_listener(&self) -> Option<Listener> {
        if let Some(detail_key) = self.interaction.detail_key.as_ref() {
            return self
                .runtime
                .ports
                .value()
                .and_then(|listeners| {
                    listeners
                        .iter()
                        .find(|listener| listener_key(listener) == *detail_key)
                })
                .cloned();
        }
        let keys = self.current_port_keys();
        let selected = match self.interaction.selection_key.as_ref() {
            Some(key) if keys.contains(key) => Some(key.clone()),
            Some(_) => None,
            None => keys.first().cloned(),
        }?;
        self.runtime
            .ports
            .value()
            .and_then(|listeners| {
                listeners
                    .iter()
                    .find(|listener| listener_key(listener) == selected)
            })
            .cloned()
    }

    fn selected_storage_artifact(&self) -> Option<Artifact> {
        let keys = self.current_storage_keys();
        let selected = match self.interaction.selection_key.as_ref() {
            Some(key) if keys.contains(key) => Some(key.clone()),
            Some(_) => None,
            None => keys.first().cloned(),
        }?;
        current_artifacts(&self.runtime, &self.artifacts_in_generation)
            .into_iter()
            .find(|artifact| artifact_key(&artifact.path) == selected)
    }

    fn current_storage_keys(&self) -> Vec<String> {
        self.snapshot()
            .artifacts
            .iter()
            .filter(|item| {
                artifact_passes_filters(
                    item,
                    &self.interaction.storage_kind_filters,
                    &self.interaction.storage_state_filters,
                ) && artifact_matches_search(item, self.interaction.active_search())
            })
            .map(|item| artifact_key(&item.artifact.path))
            .collect()
    }

    fn align_selection_scroll(&mut self) {
        let keys = match self.interaction.tab {
            AppTab::Storage => self.current_storage_keys(),
            AppTab::Ports => self.current_port_keys(),
            AppTab::Overview => Vec::new(),
        };
        if let Some(selected) = self.interaction.selection_key.as_ref() {
            if let Some(index) = keys.iter().position(|key| key == selected) {
                self.interaction.scroll = index;
            }
        }
    }

    fn current_list_len(&self) -> usize {
        match self.interaction.tab {
            AppTab::Overview => 3,
            AppTab::Storage => self.current_storage_keys().len(),
            AppTab::Ports => self
                .runtime
                .ports
                .value()
                .map(|listeners| listeners.len())
                .unwrap_or(0),
        }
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

fn current_artifacts(runtime: &RuntimeState, in_generation: &[Artifact]) -> Vec<Artifact> {
    match &runtime.disk.status {
        crate::runtime::DiskScanStatus::Success { artifacts, .. }
        | crate::runtime::DiskScanStatus::Partial { artifacts, .. } => artifacts.clone(),
        crate::runtime::DiskScanStatus::InProgress => in_generation.to_vec(),
        _ => Vec::new(),
    }
}

fn toggle_filter_value<T: PartialEq + Ord>(values: &mut Vec<T>, value: T) {
    if let Some(index) = values.iter().position(|item| *item == value) {
        values.remove(index);
    } else {
        values.push(value);
        values.sort();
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

#[cfg(test)]
mod tests {
    use std::{net::IpAddr, path::PathBuf, time::UNIX_EPOCH};

    use crate::{
        disk_worker::DiskWorkerCompletion,
        domain::{
            AddressFamily, ArtifactKind, DetectionReason, EndpointKey, IssueCause, IssueDetail,
            IssueSource, IssueSubject, Measurement,
        },
        platform::test_mount_table,
        runtime::DiskScanStatus,
        signals::{LARGE_THRESHOLD_BYTES, OLD_THRESHOLD_SECONDS},
    };

    use super::*;
    use std::time::Duration;

    const T0: SystemTime = UNIX_EPOCH;

    fn artifact(path: &str, boundary: Option<&str>, size: ByteCount, age: u64) -> Artifact {
        Artifact {
            path: PathBuf::from(path),
            kind: ArtifactKind::Dependencies,
            detection_reason: DetectionReason::NodeModulesWithPackageJson,
            size,
            latest_modified: Measurement::complete(SystemTime::now() - Duration::from_secs(age)),
            shared_files: false,
            project_boundary: boundary.map(PathBuf::from),
        }
    }

    fn listener(port: u16, boundary: Option<&str>) -> Listener {
        Listener {
            key: EndpointKey {
                pid: 1,
                start_token: "start".to_string(),
                address_family: AddressFamily::Ipv4,
                address: IpAddr::from([127, 0, 0, 1]),
                scope_id: None,
                port,
            },
            owner_uid: None,
            process_name: None,
            working_directory: Measurement::unknown(),
            project_boundary: boundary.map(PathBuf::from),
            started_at: Measurement::unknown(),
            has_controlling_terminal: Some(true),
        }
    }

    #[test]
    fn startup_renders_before_starting_measurements() {
        let mut app = AppController::new();
        let actions = app.startup();

        assert!(matches!(actions[0], AppAction::Render(_)));
        assert!(actions
            .iter()
            .any(|action| matches!(action, AppAction::StartDiskScan { generation: 1 })));
        assert!(actions
            .iter()
            .any(|action| matches!(action, AppAction::StartPortsScan { request_id: 1 })));
    }

    #[test]
    fn search_and_tab_input_redraw_without_rescanning() {
        let mut app = AppController::new();
        app.startup();
        let before_generation = app.runtime.disk_generation;

        app.handle_input(AppInput::StartSearch, 0, 24, 80);
        let search = app.handle_input(AppInput::SearchChar('n'), 0, 24, 80);
        app.handle_input(AppInput::Enter, 0, 24, 80);
        let tab = app.handle_input(AppInput::NextTab, 0, 24, 80);

        assert!(search
            .iter()
            .all(|action| matches!(action, AppAction::Render(_))));
        assert!(tab
            .iter()
            .all(|action| matches!(action, AppAction::Render(_))));
        assert_eq!(app.runtime.disk_generation, before_generation);
        assert_eq!(app.interaction.search, "n");
        assert_eq!(app.interaction.tab, AppTab::Storage);
    }

    #[test]
    fn repeated_rescans_cancel_previous_generation_and_start_one_replacement() {
        let mut app = AppController::new();
        app.startup();

        let first = app.handle_input(AppInput::Rescan, 0, 24, 80);
        let second = app.handle_input(AppInput::Rescan, 1, 24, 80);

        assert!(first.contains(&AppAction::CancelDiskScan { generation: 1 }));
        assert!(first.contains(&AppAction::StartDiskScan { generation: 2 }));
        assert!(second.contains(&AppAction::CancelDiskScan { generation: 2 }));
        assert!(second.contains(&AppAction::StartDiskScan { generation: 3 }));
        assert_eq!(
            second
                .iter()
                .filter(|action| matches!(action, AppAction::StartDiskScan { .. }))
                .count(),
            1
        );
    }

    #[test]
    fn confirmed_values_are_combined_with_live_old_and_large() {
        let mut app = AppController::new();
        app.startup();
        let artifact = artifact(
            "/repo/app/node_modules",
            Some("/repo/app"),
            ByteCount::Exact(LARGE_THRESHOLD_BYTES),
            OLD_THRESHOLD_SECONDS,
        );
        app.handle_disk_event(DiskWorkerEvent::Artifact {
            generation: 1,
            artifact,
        });
        app.handle_disk_event(DiskWorkerEvent::Volume {
            generation: 1,
            usage: VolumeUsage {
                total: ByteCount::Exact(100),
                used: ByteCount::Exact(40),
                available: ByteCount::Exact(60),
                issues: Vec::new(),
            },
        });
        app.handle_disk_event(DiskWorkerEvent::Completed {
            generation: 1,
            completion: DiskWorkerCompletion::Success,
        });
        app.handle_ports_result(
            1,
            PortsOutcome::Success {
                listeners: vec![listener(8080, Some("/repo/app"))],
            },
            T0,
        );

        let snapshot = app.snapshot();
        assert!(matches!(snapshot.disk, DiskScanStatus::Success { .. }));
        assert_eq!(
            snapshot.volume.as_ref().unwrap().available,
            ByteCount::Exact(60)
        );
        assert_eq!(snapshot.artifacts.len(), 1);
        assert!(snapshot.artifacts[0].live);
        assert!(snapshot.artifacts[0].signals.old.is_some());
        assert!(snapshot.artifacts[0].signals.large.is_some());
    }

    #[test]
    fn quit_cancels_active_work_and_stops() {
        let mut app = AppController::new();
        app.startup();
        let actions = app.handle_input(AppInput::Quit, 0, 24, 80);

        assert!(actions.contains(&AppAction::CancelDiskScan { generation: 1 }));
        assert!(actions.contains(&AppAction::CancelPortsScan { request_id: 1 }));
        assert_eq!(actions.last(), Some(&AppAction::Stop));
    }

    #[test]
    fn enter_while_help_is_open_does_not_change_the_underlying_tab() {
        let mut app = AppController::new();
        app.startup();
        assert_eq!(app.interaction.tab, AppTab::Overview);
        app.handle_input(AppInput::ShowHelp, 0, 24, 80);

        let actions = app.handle_input(AppInput::Enter, 0, 24, 80);

        assert!(actions.is_empty());
        assert_eq!(app.interaction.tab, AppTab::Overview);
        assert!(app.interaction.help_open);
    }

    #[test]
    fn overview_selects_largest_category_and_enter_filters_storage() {
        let mut app = AppController::new();
        app.startup();
        let mut dependency = artifact("/repo/app/node_modules", None, ByteCount::Exact(100), 0);
        dependency.kind = ArtifactKind::Dependencies;
        let mut output = artifact("/repo/app/target", None, ByteCount::Exact(300), 0);
        output.kind = ArtifactKind::BuildOutput;
        for artifact in [dependency, output] {
            app.handle_disk_event(DiskWorkerEvent::Artifact {
                generation: 1,
                artifact,
            });
        }
        app.handle_disk_event(DiskWorkerEvent::Completed {
            generation: 1,
            completion: DiskWorkerCompletion::Success,
        });

        let overview = app.snapshot().overview;
        assert_eq!(overview.selected_category, ArtifactKind::BuildOutput);
        assert!(overview.proportions_visible);
        assert_eq!(overview.dev_files, ByteCount::Exact(400));
        assert_eq!(
            overview
                .selected_largest()
                .map(|largest| largest.path.as_path()),
            Some(std::path::Path::new("/repo/app/target"))
        );

        app.handle_input(AppInput::Enter, 0, 24, 80);
        assert_eq!(app.interaction.tab, AppTab::Storage);
        assert_eq!(
            app.interaction.storage_kind_filters,
            vec![ArtifactKind::BuildOutput]
        );
    }

    #[test]
    fn storage_and_ports_lists_can_scroll_to_later_rows() {
        let mut app = AppController::new();
        app.startup();
        app.handle_input(AppInput::Enter, 0, 24, 80);
        assert_eq!(app.interaction.tab, AppTab::Storage);

        app.handle_input(AppInput::PageDown, 0, 24, 80);
        assert_eq!(app.interaction.scroll, 0);

        for index in 0..25 {
            let artifact = artifact(
                &format!("/repo/app/target-{index}"),
                None,
                ByteCount::Exact(1),
                0,
            );
            app.handle_disk_event(DiskWorkerEvent::Artifact {
                generation: 1,
                artifact,
            });
        }
        app.handle_input(AppInput::PageDown, 0, 15, 80);
        assert_eq!(app.interaction.scroll, 1);
        app.handle_input(AppInput::PageDown, 0, 15, 80);
        assert_eq!(app.interaction.scroll, 4);
        app.handle_input(AppInput::PageDown, 0, 15, 80);
        assert_eq!(app.interaction.scroll, 7);
    }

    #[test]
    fn storage_selection_follows_the_visible_filtered_rows() {
        let mut app = AppController::new();
        app.startup();
        let mut first = artifact("/repo/app/target-a", None, ByteCount::Exact(300), 0);
        first.kind = ArtifactKind::BuildOutput;
        let mut second = artifact("/repo/app/target-b", None, ByteCount::Exact(200), 0);
        second.kind = ArtifactKind::BuildOutput;
        let dependency = artifact("/repo/app/node_modules", None, ByteCount::Exact(100), 0);
        for artifact in [first, second, dependency] {
            app.handle_disk_event(DiskWorkerEvent::Artifact {
                generation: 1,
                artifact,
            });
        }
        app.handle_input(AppInput::Enter, 0, 24, 80);
        assert_eq!(
            app.interaction.storage_kind_filters,
            vec![ArtifactKind::BuildOutput]
        );

        app.handle_input(AppInput::MoveUp, 0, 24, 80);
        assert_eq!(
            app.interaction.selection_key,
            Some(artifact_key(std::path::Path::new("/repo/app/target-a")))
        );
        app.handle_input(AppInput::MoveDown, 0, 24, 80);
        assert_eq!(
            app.interaction.selection_key,
            Some(artifact_key(std::path::Path::new("/repo/app/target-b")))
        );
        app.handle_input(AppInput::MoveDown, 0, 24, 80);
        assert_eq!(
            app.interaction.selection_key,
            Some(artifact_key(std::path::Path::new("/repo/app/target-b")))
        );
    }

    #[test]
    fn storage_detail_scrolls_to_the_end_and_escape_restores_selection() {
        let mut app = AppController::new();
        app.startup();
        let long_path = format!("/repo/{}/node_modules", "長いプロジェクト名".repeat(16));
        app.handle_disk_event(DiskWorkerEvent::Artifact {
            generation: 1,
            artifact: artifact(&long_path, None, ByteCount::Exact(100), 0),
        });
        app.interaction.tab = AppTab::Storage;
        app.handle_input(AppInput::Enter, 0, 24, 20);
        let key = artifact_key(std::path::Path::new(&long_path));
        assert_eq!(app.interaction.detail_key, Some(key.clone()));

        for _ in 0..100 {
            app.handle_input(AppInput::MoveDown, 0, 24, 20);
        }
        let end_scroll = app.interaction.detail_scroll;
        assert!(end_scroll > 0);
        app.handle_input(AppInput::MoveDown, 0, 24, 20);
        assert_eq!(app.interaction.detail_scroll, end_scroll);

        app.interaction.selection_key = Some(key.clone());
        app.interaction.scroll = 3;
        app.handle_input(AppInput::Escape, 0, 24, 20);
        assert_eq!(app.interaction.detail_key, None);
        assert_eq!(app.interaction.selection_key, Some(key));
        assert_eq!(app.interaction.scroll, 3);
    }

    #[test]
    fn manual_rescan_preserves_a_vanished_selected_listener() {
        let mut app = AppController::new();
        app.startup();
        let original = listener(3000, Some("/repo/app"));
        app.interaction.tab = AppTab::Ports;
        app.handle_ports_result(
            1,
            PortsOutcome::Success {
                listeners: vec![original.clone()],
            },
            T0,
        );
        app.interaction.selection_key = Some(listener_key(&original));

        app.handle_input(AppInput::Rescan, 10, 24, 80);
        app.handle_ports_result(2, PortsOutcome::Success { listeners: vec![] }, T0);

        assert_eq!(
            app.snapshot().missing_listener.as_ref().map(listener_key),
            Some(listener_key(&original))
        );
    }

    #[test]
    fn entering_ports_selects_the_first_row_before_it_can_disappear() {
        let mut app = AppController::new();
        app.startup();
        let original = listener(3000, Some("/repo/app"));
        app.handle_ports_result(
            1,
            PortsOutcome::Success {
                listeners: vec![original.clone()],
            },
            T0,
        );

        app.handle_input(AppInput::NextTab, 0, 24, 80);
        app.handle_input(AppInput::NextTab, 0, 24, 80);

        assert_eq!(app.interaction.tab, AppTab::Ports);
        assert_eq!(app.interaction.selection_key, Some(listener_key(&original)));
        app.handle_ports_result(2, PortsOutcome::Success { listeners: vec![] }, T0);
        assert_eq!(
            app.snapshot().missing_listener.as_ref().map(listener_key),
            Some(listener_key(&original))
        );
    }

    #[test]
    fn port_selection_keys_follow_display_order() {
        let mut app = AppController::new();
        let mut high = listener(4000, None);
        high.key.pid = 2;
        high.key.start_token = "high".to_string();
        let mut low = listener(3000, None);
        low.key.pid = 1;
        low.key.start_token = "low".to_string();
        app.runtime.ports = Observation::Success {
            value: vec![high, low.clone()],
            observed_at: T0,
        };

        assert_eq!(app.current_port_keys().first(), Some(&listener_key(&low)));
    }

    fn app_with_related_artifact(listeners: Vec<Listener>) -> AppController {
        let mut app = AppController::new();
        app.startup();
        app.handle_disk_event(DiskWorkerEvent::Artifact {
            generation: 1,
            artifact: artifact(
                "/repo/app/node_modules",
                Some("/repo/app"),
                ByteCount::Exact(100),
                0,
            ),
        });
        app.handle_disk_event(DiskWorkerEvent::Completed {
            generation: 1,
            completion: DiskWorkerCompletion::Success,
        });
        app.handle_ports_result(1, PortsOutcome::Success { listeners }, T0);
        app.interaction.tab = AppTab::Storage;
        app.interaction.selection_key =
            Some(artifact_key(std::path::Path::new("/repo/app/node_modules")));
        app
    }

    #[test]
    fn overview_p_uses_only_the_displayed_largest_artifact() {
        let mut app = AppController::new();
        app.startup();
        for item in [
            artifact(
                "/repo/large/node_modules",
                Some("/repo/large"),
                ByteCount::Exact(200),
                0,
            ),
            artifact(
                "/repo/small/node_modules",
                Some("/repo/small"),
                ByteCount::Exact(100),
                0,
            ),
        ] {
            app.handle_disk_event(DiskWorkerEvent::Artifact {
                generation: 1,
                artifact: item,
            });
        }
        app.handle_disk_event(DiskWorkerEvent::Completed {
            generation: 1,
            completion: DiskWorkerCompletion::Success,
        });
        app.handle_ports_result(
            1,
            PortsOutcome::Success {
                listeners: vec![listener(3000, Some("/repo/small"))],
            },
            T0,
        );

        app.handle_input(AppInput::JumpToPorts, 0, 24, 80);

        assert_eq!(app.interaction.tab, AppTab::Overview);
    }

    #[test]
    fn overview_search_p_uses_the_selected_result_artifact() {
        let mut app = AppController::new();
        app.startup();
        for item in [
            artifact(
                "/repo/large-5173/node_modules",
                Some("/repo/large-5173"),
                ByteCount::Exact(200),
                0,
            ),
            artifact(
                "/repo/small-5173/node_modules",
                Some("/repo/small-5173"),
                ByteCount::Exact(100),
                0,
            ),
        ] {
            app.handle_disk_event(DiskWorkerEvent::Artifact {
                generation: 1,
                artifact: item,
            });
        }
        app.handle_disk_event(DiskWorkerEvent::Completed {
            generation: 1,
            completion: DiskWorkerCompletion::Success,
        });
        let related = listener(5173, Some("/repo/small-5173"));
        app.handle_ports_result(
            1,
            PortsOutcome::Success {
                listeners: vec![related.clone()],
            },
            T0,
        );
        app.interaction.search = "5173".to_string();
        app.handle_input(AppInput::MoveDown, 0, 24, 80);

        app.handle_input(AppInput::JumpToPorts, 0, 24, 80);

        assert_eq!(app.interaction.tab, AppTab::Ports);
        assert_eq!(app.interaction.selection_key, Some(listener_key(&related)));
    }

    #[test]
    fn p_with_one_related_listener_selects_it_and_escape_restores_storage() {
        let related = listener(3000, Some("/repo/app"));
        let mut other = listener(4000, Some("/repo/other"));
        other.key.pid = 2;
        other.key.start_token = "other".to_string();
        let mut app = app_with_related_artifact(vec![related.clone(), other]);
        app.interaction.storage_kind_filters = vec![ArtifactKind::Dependencies];
        app.interaction.scroll = 2;
        app.interaction.search = "node_modules".to_string();

        app.handle_input(AppInput::JumpToPorts, 0, 24, 80);

        assert_eq!(app.interaction.tab, AppTab::Ports);
        assert_eq!(app.interaction.port_key_filter, None);
        assert_eq!(app.interaction.selection_key, Some(listener_key(&related)));
        assert_eq!(app.interaction.search, "");

        app.handle_input(AppInput::Escape, 0, 24, 80);

        assert_eq!(app.interaction.tab, AppTab::Storage);
        assert_eq!(
            app.interaction.selection_key,
            Some(artifact_key(std::path::Path::new("/repo/app/node_modules")))
        );
        assert_eq!(
            app.interaction.storage_kind_filters,
            vec![ArtifactKind::Dependencies]
        );
        assert_eq!(app.interaction.scroll, 2);
        assert_eq!(app.interaction.search, "node_modules");
    }

    #[test]
    fn p_with_multiple_related_listeners_filters_ports() {
        let first = listener(3000, Some("/repo/app"));
        let mut second = listener(3001, Some("/repo/app"));
        second.key.pid = 2;
        second.key.start_token = "second".to_string();
        let mut unrelated = listener(4000, Some("/repo/other"));
        unrelated.key.pid = 3;
        unrelated.key.start_token = "other".to_string();
        let mut app = app_with_related_artifact(vec![first.clone(), second.clone(), unrelated]);

        app.handle_input(AppInput::JumpToPorts, 0, 24, 80);

        assert_eq!(app.interaction.tab, AppTab::Ports);
        assert_eq!(
            app.interaction.port_key_filter,
            Some(vec![listener_key(&first), listener_key(&second)])
        );
    }

    #[test]
    fn p_does_not_move_without_current_related_listeners() {
        let unrelated = listener(3000, Some("/repo/other"));
        let mut app = app_with_related_artifact(vec![unrelated]);
        app.handle_input(AppInput::JumpToPorts, 0, 24, 80);
        assert_eq!(app.interaction.tab, AppTab::Storage);

        let related = listener(3000, Some("/repo/app"));
        let mut app = app_with_related_artifact(vec![related]);
        app.runtime.ports_request = 2;
        app.handle_ports_result(2, PortsOutcome::Success { listeners: vec![] }, T0);
        app.handle_input(AppInput::JumpToPorts, 0, 24, 80);
        assert_eq!(app.interaction.tab, AppTab::Storage);
    }

    #[test]
    fn p_does_not_move_from_stale_ports() {
        let related = listener(3000, Some("/repo/app"));
        let mut app = app_with_related_artifact(vec![related]);
        app.runtime.ports_request = 2;
        app.handle_ports_result(2, PortsOutcome::Failure { issues: Vec::new() }, T0);

        assert!(matches!(app.runtime.ports, Observation::Stale { .. }));
        app.handle_input(AppInput::JumpToPorts, 0, 24, 80);

        assert_eq!(app.interaction.tab, AppTab::Storage);
    }

    #[test]
    fn missing_port_detail_scroll_includes_the_missing_notice() {
        let mut app = AppController::new();
        app.startup();
        let mut original = listener(3000, Some("/repo/app"));
        original.key.start_token = "original".to_string();
        app.interaction.tab = AppTab::Ports;
        app.handle_ports_result(
            1,
            PortsOutcome::Success {
                listeners: vec![original.clone()],
            },
            T0,
        );
        app.interaction.selection_key = Some(listener_key(&original));
        app.interaction.detail_key = Some(listener_key(&original));
        app.handle_ports_result(2, PortsOutcome::Success { listeners: vec![] }, T0);

        let with_notice = app.detail_max_scroll(5, 10);
        app.missing_listener = None;
        let without_notice = app.detail_max_scroll(5, 10);

        assert_eq!(with_notice, without_notice + 1);
    }

    fn app_with_searchable_artifact_and_port() -> AppController {
        let mut app = AppController::new();
        app.startup();
        app.handle_disk_event(DiskWorkerEvent::Artifact {
            generation: 1,
            artifact: artifact(
                "/repo/アプリ-5173/node_modules",
                Some("/repo/アプリ-5173"),
                ByteCount::Exact(100),
                0,
            ),
        });
        app.handle_disk_event(DiskWorkerEvent::Completed {
            generation: 1,
            completion: DiskWorkerCompletion::Success,
        });
        let mut related = listener(5173, Some("/repo/アプリ-5173"));
        related.process_name = Some("node".to_string());
        app.handle_ports_result(
            1,
            PortsOutcome::Success {
                listeners: vec![related],
            },
            T0,
        );
        app
    }

    #[test]
    fn search_edit_commits_q_and_digits_and_escape_stages_are_distinct() {
        let mut app = AppController::new();
        app.handle_input(AppInput::StartSearch, 0, 24, 80);
        app.handle_input(AppInput::SearchChar('q'), 0, 24, 80);
        app.handle_input(AppInput::SearchChar('5'), 0, 24, 80);
        app.handle_input(AppInput::Enter, 0, 24, 80);
        assert_eq!(app.interaction.search, "q5");

        app.handle_input(AppInput::StartSearch, 0, 24, 80);
        app.handle_input(AppInput::SearchChar('x'), 0, 24, 80);
        app.handle_input(AppInput::Escape, 0, 24, 80);
        assert_eq!(app.interaction.search, "q5");
        assert!(!app.interaction.search_editing);

        app.handle_input(AppInput::Escape, 0, 24, 80);
        assert_eq!(app.interaction.search, "");
    }

    #[test]
    fn overview_search_splits_storage_and_ports_and_opens_details() {
        let mut app = app_with_searchable_artifact_and_port();
        app.handle_input(AppInput::StartSearch, 0, 24, 80);
        for character in "5173".chars() {
            app.handle_input(AppInput::SearchChar(character), 0, 24, 80);
        }
        app.handle_input(AppInput::Enter, 0, 24, 80);

        let rows = overview_search_rows(&app.snapshot());
        assert_eq!(rows.len(), 2);
        assert!(matches!(rows[0], OverviewSearchRow::Artifact(_)));
        assert!(matches!(rows[1], OverviewSearchRow::Listener(_)));

        app.handle_input(AppInput::Enter, 0, 24, 80);
        assert_eq!(app.interaction.tab, AppTab::Storage);
        assert!(app.interaction.detail_key.is_some());

        let mut app = app_with_searchable_artifact_and_port();
        app.interaction.search = "5173".to_string();
        app.handle_input(AppInput::MoveDown, 0, 24, 80);
        app.handle_input(AppInput::Enter, 0, 24, 80);
        assert_eq!(app.interaction.tab, AppTab::Ports);
        assert!(app.interaction.detail_key.is_some());
    }

    #[test]
    fn escape_from_overview_search_detail_returns_to_the_result_position() {
        let mut app = app_with_searchable_artifact_and_port();
        app.interaction.search = "5173".to_string();
        let rows = overview_search_rows(&app.snapshot());
        let artifact_row = rows[0].key().to_string();
        app.interaction.selection_key = Some(artifact_row.clone());
        app.interaction.scroll = 1;

        app.handle_input(AppInput::Enter, 0, 24, 80);
        assert_eq!(app.interaction.tab, AppTab::Storage);
        assert!(app.interaction.detail_key.is_some());

        app.handle_input(AppInput::Escape, 0, 24, 80);
        assert_eq!(app.interaction.tab, AppTab::Storage);
        app.handle_input(AppInput::Escape, 0, 24, 80);

        assert_eq!(app.interaction.tab, AppTab::Overview);
        assert_eq!(app.interaction.search, "5173");
        assert_eq!(app.interaction.selection_key, Some(artifact_row));
        assert_eq!(app.interaction.scroll, 1);
    }

    #[test]
    fn nested_related_port_navigation_returns_through_each_parent_state() {
        let mut app = app_with_searchable_artifact_and_port();
        app.interaction.search = "5173".to_string();
        let rows = overview_search_rows(&app.snapshot());
        let artifact_row = rows[0].key().to_string();
        app.interaction.selection_key = Some(artifact_row.clone());

        app.handle_input(AppInput::Enter, 0, 24, 80);
        app.handle_input(AppInput::JumpToPorts, 0, 24, 80);
        assert_eq!(app.interaction.tab, AppTab::Ports);

        app.handle_input(AppInput::Escape, 0, 24, 80);
        assert_eq!(app.interaction.tab, AppTab::Storage);
        assert!(app.interaction.detail_key.is_some());
        app.handle_input(AppInput::Escape, 0, 24, 80);
        assert!(app.interaction.detail_key.is_none());
        app.handle_input(AppInput::Escape, 0, 24, 80);

        assert_eq!(app.interaction.tab, AppTab::Overview);
        assert_eq!(app.interaction.search, "5173");
        assert_eq!(app.interaction.selection_key, Some(artifact_row));
    }

    #[test]
    fn escape_clears_search_made_inside_related_ports_before_returning() {
        let related = listener(3000, Some("/repo/app"));
        let mut app = app_with_related_artifact(vec![related]);
        app.handle_input(AppInput::JumpToPorts, 0, 24, 80);
        assert_eq!(app.interaction.tab, AppTab::Ports);

        app.handle_input(AppInput::StartSearch, 0, 24, 80);
        app.handle_input(AppInput::SearchChar('3'), 0, 24, 80);
        app.handle_input(AppInput::Enter, 0, 24, 80);
        assert_eq!(app.interaction.search, "3");

        app.handle_input(AppInput::Escape, 0, 24, 80);
        assert_eq!(app.interaction.tab, AppTab::Ports);
        assert_eq!(app.interaction.search, "");

        app.handle_input(AppInput::Escape, 0, 24, 80);
        assert_eq!(app.interaction.tab, AppTab::Storage);
    }

    #[test]
    fn japanese_and_process_values_are_searchable() {
        let app = app_with_searchable_artifact_and_port();
        let snapshot = app.snapshot();
        let artifact = snapshot.artifacts.first().unwrap();
        let listener = snapshot.ports.value().unwrap().first().unwrap();

        assert!(artifact_matches_search(artifact, "アプリ"));
        assert!(artifact_matches_search(artifact, "node"));
        assert!(artifact_matches_search(artifact, "5173"));
        assert!(listener_matches_search(listener, "node"));
        assert!(listener_matches_search(listener, "5173"));
    }

    #[test]
    fn enter_on_ports_opens_the_selected_listener_detail() {
        let mut app = AppController::new();
        app.startup();
        app.interaction.tab = AppTab::Ports;
        let listener = listener(3000, Some("/repo/app"));
        app.handle_ports_result(
            1,
            PortsOutcome::Success {
                listeners: vec![listener.clone()],
            },
            T0,
        );

        app.handle_input(AppInput::Enter, 0, 24, 80);

        assert_eq!(app.interaction.detail_key, Some(listener_key(&listener)));
        assert_eq!(app.interaction.selection_key, Some(listener_key(&listener)));
    }

    #[test]
    fn vanished_selected_listener_stays_selected_instead_of_reused_pid() {
        let mut app = AppController::new();
        app.startup();
        let mut original = listener(3000, Some("/repo/app"));
        original.key.pid = 42;
        original.key.start_token = "original".to_string();
        app.interaction.tab = AppTab::Ports;
        app.handle_ports_result(
            1,
            PortsOutcome::Success {
                listeners: vec![original.clone()],
            },
            T0,
        );
        app.interaction.selection_key = Some(listener_key(&original));

        let mut reused = original.clone();
        reused.key.start_token = "reused".to_string();
        app.handle_ports_result(
            2,
            PortsOutcome::Success {
                listeners: vec![reused],
            },
            T0,
        );

        assert_eq!(app.interaction.selection_key, Some(listener_key(&original)));
        let snapshot = app.snapshot();
        assert_eq!(
            snapshot.missing_listener.as_ref().map(listener_key),
            Some(listener_key(&original))
        );
    }

    #[test]
    fn enter_does_not_replace_a_missing_selection_with_another_artifact() {
        let mut app = AppController::new();
        app.startup();
        app.handle_disk_event(DiskWorkerEvent::Artifact {
            generation: 1,
            artifact: artifact("/repo/app/node_modules", None, ByteCount::Exact(100), 0),
        });
        app.interaction.tab = AppTab::Storage;
        app.interaction.selection_key = Some("ffff".to_string());

        app.handle_input(AppInput::Enter, 0, 24, 80);

        assert_eq!(app.interaction.detail_key, None);
    }

    fn add_artifacts_and_complete(app: &mut AppController, artifacts: Vec<Artifact>) {
        for artifact in artifacts {
            app.handle_disk_event(DiskWorkerEvent::Artifact {
                generation: 1,
                artifact,
            });
        }
        app.handle_disk_event(DiskWorkerEvent::Completed {
            generation: 1,
            completion: DiskWorkerCompletion::Success,
        });
    }

    fn sorted_paths(app: &AppController) -> Vec<String> {
        app.snapshot()
            .artifacts
            .iter()
            .map(|item| item.artifact.path.display().to_string())
            .collect()
    }

    #[test]
    fn measuring_appends_rows_and_completion_sorts_ties_and_missing_values_last() {
        let mut app = AppController::new();
        app.startup();
        let mut first = artifact("/repo/z", None, ByteCount::Exact(10), 100);
        first.kind = ArtifactKind::BuildOutput;
        let mut second = artifact("/repo/a", None, ByteCount::Exact(10), 50);
        second.kind = ArtifactKind::BuildOutput;
        let mut third = artifact("/repo/m", None, ByteCount::Unknown, 10);
        third.kind = ArtifactKind::BuildOutput;
        third.latest_modified = Measurement::unknown();
        for artifact in [first.clone(), second.clone(), third.clone()] {
            app.handle_disk_event(DiskWorkerEvent::Artifact {
                generation: 1,
                artifact,
            });
        }

        assert_eq!(sorted_paths(&app), vec!["/repo/z", "/repo/a", "/repo/m"]);
        let selected = artifact_key(&first.path);
        app.interaction.tab = AppTab::Storage;
        app.interaction.selection_key = Some(selected.clone());

        app.handle_disk_event(DiskWorkerEvent::Completed {
            generation: 1,
            completion: DiskWorkerCompletion::Success,
        });

        assert_eq!(sorted_paths(&app), vec!["/repo/a", "/repo/z", "/repo/m"]);
        assert_eq!(app.interaction.selection_key, Some(selected));
        assert_eq!(app.interaction.scroll, 1);

        app.handle_input(AppInput::CycleSort, 0, 24, 80);
        assert_eq!(app.interaction.storage_sort, StorageSort::Oldest);
        assert_eq!(sorted_paths(&app), vec!["/repo/z", "/repo/a", "/repo/m"]);

        app.handle_input(AppInput::CycleSort, 0, 24, 80);
        assert_eq!(app.interaction.storage_sort, StorageSort::Path);
        assert_eq!(sorted_paths(&app), vec!["/repo/a", "/repo/m", "/repo/z"]);
    }

    #[test]
    fn storage_filters_or_within_a_group_and_and_across_groups_and_search() {
        let mut app = AppController::new();
        app.startup();
        let mut large_dependency = artifact(
            "/repo/app/node_modules",
            None,
            ByteCount::Exact(LARGE_THRESHOLD_BYTES),
            0,
        );
        large_dependency.kind = ArtifactKind::Dependencies;
        let mut old_build = artifact(
            "/repo/app/target",
            None,
            ByteCount::Exact(10),
            OLD_THRESHOLD_SECONDS,
        );
        old_build.kind = ArtifactKind::BuildOutput;
        let mut plain_cache = artifact("/repo/cache", None, ByteCount::Exact(10), 0);
        plain_cache.kind = ArtifactKind::ToolCache;
        add_artifacts_and_complete(
            &mut app,
            vec![
                large_dependency.clone(),
                old_build.clone(),
                plain_cache.clone(),
            ],
        );
        app.interaction.tab = AppTab::Storage;

        app.interaction.storage_kind_filters =
            vec![ArtifactKind::Dependencies, ArtifactKind::BuildOutput];
        assert_eq!(
            app.current_storage_keys(),
            vec![
                artifact_key(&large_dependency.path),
                artifact_key(&old_build.path)
            ]
        );

        app.interaction.storage_state_filters = vec![StorageStateFilter::Large];
        assert_eq!(
            app.current_storage_keys(),
            vec![artifact_key(&large_dependency.path)]
        );

        app.interaction.storage_state_filters =
            vec![StorageStateFilter::Large, StorageStateFilter::Old];
        assert_eq!(
            app.current_storage_keys(),
            vec![
                artifact_key(&large_dependency.path),
                artifact_key(&old_build.path)
            ]
        );

        app.interaction.search = "target".to_string();
        assert_eq!(
            app.current_storage_keys(),
            vec![artifact_key(&old_build.path)]
        );
    }

    #[test]
    fn cleanup_selection_defaults_empty_toggles_by_path_and_keeps_basis() {
        let mut app = AppController::new();
        app.startup();
        app.set_observed_at(T0);
        let dependency = artifact(
            "/repo/app/node_modules",
            Some("/repo/app"),
            ByteCount::Exact(100),
            0,
        );
        let mut cache = artifact("/repo/cache", None, ByteCount::Exact(200), 0);
        cache.kind = ArtifactKind::ToolCache;
        cache.detection_reason = DetectionReason::KnownToolCache;
        add_artifacts_and_complete(&mut app, vec![dependency.clone(), cache]);
        app.interaction.tab = AppTab::Storage;

        assert!(app.interaction.cleanup_selections.is_empty());
        // The larger cache is the initial row and must not be selectable.
        app.handle_input(AppInput::ToggleCleanupSelection, 0, 24, 80);
        assert!(app.interaction.cleanup_selections.is_empty());

        app.handle_input(AppInput::MoveDown, 0, 24, 80);
        assert_eq!(
            app.interaction.selection_key,
            Some(artifact_key(&dependency.path))
        );
        app.handle_input(AppInput::ToggleCleanupSelection, 0, 24, 80);
        assert_eq!(app.interaction.cleanup_selections.len(), 1);
        let selection = &app.interaction.cleanup_selections[0];
        assert_eq!(selection.path, dependency.path);
        assert_eq!(
            selection.parent,
            dependency.path.parent().map(Path::to_path_buf)
        );
        assert_eq!(selection.kind, ArtifactKind::Dependencies);
        assert_eq!(
            selection.detection_reason,
            DetectionReason::NodeModulesWithPackageJson
        );
        assert_eq!(selection.project_boundary, dependency.project_boundary);
        assert_eq!(selection.size_at_selection, dependency.size);
        assert_eq!(selection.selected_at, T0);

        app.interaction.storage_kind_filters = vec![ArtifactKind::BuildOutput];
        app.handle_input(AppInput::CycleSort, 0, 24, 80);
        assert_eq!(app.interaction.cleanup_selections.len(), 1);
        assert_eq!(app.interaction.cleanup_selections[0].path, dependency.path);

        app.interaction.storage_kind_filters.clear();
        app.interaction.selection_key = Some(artifact_key(&dependency.path));
        app.handle_input(AppInput::ToggleCleanupSelection, 0, 24, 80);
        assert!(app.interaction.cleanup_selections.is_empty());
    }

    #[test]
    fn successful_rescan_drops_cleanup_selections_whose_targets_are_gone() {
        let mut app = AppController::new();
        app.startup();
        let dependency = artifact("/repo/app/node_modules", None, ByteCount::Exact(100), 0);
        add_artifacts_and_complete(&mut app, vec![dependency]);
        app.interaction.tab = AppTab::Storage;
        app.handle_input(AppInput::ToggleCleanupSelection, 0, 24, 80);
        assert_eq!(app.interaction.cleanup_selections.len(), 1);

        app.handle_input(AppInput::Rescan, 1, 24, 80);
        app.handle_disk_event(DiskWorkerEvent::Completed {
            generation: 2,
            completion: DiskWorkerCompletion::Success,
        });

        assert!(app.interaction.cleanup_selections.is_empty());
    }

    #[test]
    fn rescan_refreshes_selected_cleanup_measurements_before_confirmation() {
        let fixture = cleanup_fixture(ByteCount::Exact(100));
        let mut app = cleanup_app(
            &fixture,
            PortsOutcome::Success {
                listeners: Vec::new(),
            },
        );
        assert_eq!(
            app.interaction.cleanup_selections[0].size_at_selection,
            ByteCount::Exact(100)
        );

        app.handle_input(AppInput::Rescan, 1, 24, 80);
        let generation = app.runtime.disk_generation;
        let mut measured = fixture.artifact.clone();
        measured.size = ByteCount::Exact(200);
        app.handle_disk_event(DiskWorkerEvent::Artifact {
            generation,
            artifact: measured,
        });
        app.handle_disk_event(DiskWorkerEvent::Completed {
            generation,
            completion: DiskWorkerCompletion::Success,
        });

        assert_eq!(
            app.interaction.cleanup_selections[0].size_at_selection,
            ByteCount::Exact(200)
        );
    }

    #[test]
    fn partial_rescan_keeps_cleanup_selections_until_their_state_is_known() {
        let mut app = AppController::new();
        app.startup();
        let dependency = artifact("/repo/app/node_modules", None, ByteCount::Exact(100), 0);
        add_artifacts_and_complete(&mut app, vec![dependency]);
        app.interaction.tab = AppTab::Storage;
        app.handle_input(AppInput::ToggleCleanupSelection, 0, 24, 80);

        app.handle_input(AppInput::Rescan, 1, 24, 80);
        app.handle_disk_event(DiskWorkerEvent::Completed {
            generation: 2,
            completion: DiskWorkerCompletion::Partial { issues: Vec::new() },
        });

        assert_eq!(app.interaction.cleanup_selections.len(), 1);
    }

    #[test]
    fn cleanup_selection_rejects_project_source_and_cache_rows() {
        let mut app = AppController::new();
        app.startup();
        let project = artifact("/repo/project", None, ByteCount::Exact(100), 0);
        let source = artifact("/repo/project/src", None, ByteCount::Exact(100), 0);
        let mut cache = artifact("/repo/cache", None, ByteCount::Exact(50), 0);
        cache.kind = ArtifactKind::ToolCache;
        cache.detection_reason = DetectionReason::KnownToolCache;
        add_artifacts_and_complete(&mut app, vec![project.clone(), source.clone(), cache]);
        app.interaction.tab = AppTab::Storage;

        for artifact in [project, source] {
            app.interaction.selection_key = Some(artifact_key(&artifact.path));
            app.handle_input(AppInput::ToggleCleanupSelection, 0, 24, 80);
        }

        assert!(app.interaction.cleanup_selections.is_empty());
    }

    struct CleanupFixture {
        _temp: tempfile::TempDir,
        project: PathBuf,
        target: PathBuf,
        artifact: Artifact,
    }

    fn cleanup_fixture(size: ByteCount) -> CleanupFixture {
        let temp = tempfile::TempDir::new().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let project = root.join("project");
        let target = project.join("node_modules");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(project.join("package.json"), "{}").unwrap();
        std::fs::write(target.join("index.js"), "x").unwrap();
        let artifact = Artifact {
            path: target.clone(),
            kind: ArtifactKind::Dependencies,
            detection_reason: DetectionReason::NodeModulesWithPackageJson,
            size,
            latest_modified: Measurement::complete(T0),
            shared_files: false,
            project_boundary: Some(project.clone()),
        };
        CleanupFixture {
            _temp: temp,
            project,
            target,
            artifact,
        }
    }

    fn select_cleanup_target(app: &mut AppController, artifact: &Artifact) {
        app.interaction.selection_key = Some(artifact_key(&artifact.path));
        app.handle_input(AppInput::ToggleCleanupSelection, 0, 24, 80);
    }

    fn fake_cleanup_executor(
        report: &CleanupVerificationReport,
        _mount_table: Option<&MountTable>,
        executed_at: SystemTime,
    ) -> CleanupExecutionReport {
        use crate::cleanup::{CleanupDecision, CleanupItemExecution};

        CleanupExecutionReport {
            executed_at,
            items: report
                .items
                .iter()
                .map(|item| {
                    let status = match &item.decision {
                        CleanupDecision::Candidate => CleanupExecutionStatus::Moved {
                            destination: item.selection.path.with_file_name("trashed"),
                        },
                        CleanupDecision::Hold(reason) => {
                            CleanupExecutionStatus::Held(reason.clone())
                        }
                    };
                    CleanupItemExecution {
                        selection: item.selection.clone(),
                        status,
                    }
                })
                .collect(),
        }
    }

    static UNKNOWN_OUTCOME_EXECUTIONS: std::sync::atomic::AtomicUsize =
        std::sync::atomic::AtomicUsize::new(0);

    fn outcome_cleanup_executor(
        report: &CleanupVerificationReport,
        _mount_table: Option<&MountTable>,
        executed_at: SystemTime,
    ) -> CleanupExecutionReport {
        use crate::cleanup::{CleanupDecision, CleanupItemExecution};

        CleanupExecutionReport {
            executed_at,
            items: report
                .items
                .iter()
                .map(|item| {
                    let status = match &item.decision {
                        CleanupDecision::Hold(reason) => {
                            CleanupExecutionStatus::Held(reason.clone())
                        }
                        CleanupDecision::Candidate => match item.selection.size_at_selection {
                            ByteCount::Exact(200) => {
                                UNKNOWN_OUTCOME_EXECUTIONS
                                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                CleanupExecutionStatus::Unknown {
                                    reason: "test unknown outcome".to_string(),
                                }
                            }
                            ByteCount::Exact(300) => CleanupExecutionStatus::Failed {
                                reason: "test failed outcome".to_string(),
                            },
                            _ => CleanupExecutionStatus::Moved {
                                destination: item.selection.path.with_file_name("trashed"),
                            },
                        },
                    };
                    CleanupItemExecution {
                        selection: item.selection.clone(),
                        status,
                    }
                })
                .collect(),
        }
    }

    fn cleanup_outcome_app(artifacts: Vec<Artifact>) -> AppController {
        let mut app = AppController::new();
        app.startup();
        app.set_observed_at(T0);
        app.set_mount_table(Some(test_mount_table()));
        app.set_cleanup_executor(outcome_cleanup_executor);
        add_artifacts_and_complete(&mut app, artifacts.clone());
        app.handle_ports_result(
            1,
            PortsOutcome::Success {
                listeners: Vec::new(),
            },
            T0,
        );
        app.interaction.tab = AppTab::Storage;
        for artifact in artifacts {
            app.interaction.selection_key = Some(artifact_key(&artifact.path));
            app.handle_input(AppInput::ToggleCleanupSelection, 0, 24, 80);
        }
        app
    }

    fn cleanup_app(fixture: &CleanupFixture, ports: PortsOutcome) -> AppController {
        let mut app = AppController::new();
        app.startup();
        app.set_observed_at(T0);
        app.set_mount_table(Some(test_mount_table()));
        app.set_cleanup_executor(fake_cleanup_executor);
        add_artifacts_and_complete(&mut app, vec![fixture.artifact.clone()]);
        app.handle_ports_result(1, ports, T0);
        app.interaction.tab = AppTab::Storage;
        select_cleanup_target(&mut app, &fixture.artifact);
        app
    }

    #[test]
    fn cleanup_review_starts_on_cancel_and_confirm_executes_moves() {
        let fixture = cleanup_fixture(ByteCount::Exact(100));
        let mut app = cleanup_app(
            &fixture,
            PortsOutcome::Success {
                listeners: Vec::new(),
            },
        );

        app.handle_input(AppInput::OpenCleanupReview, 0, 24, 80);
        let review = app.interaction.cleanup_review.as_ref().unwrap();
        assert_eq!(review.focus, CleanupReviewFocus::Cancel);
        assert_eq!(review.report.movable_count(), 1);
        assert!(!app.snapshot().cleanup_review_stale);

        app.handle_input(AppInput::Enter, 0, 24, 80);
        assert!(app.interaction.cleanup_review.is_none());
        assert!(app.cleanup_execution().is_none());

        app.handle_input(AppInput::OpenCleanupReview, 0, 24, 80);
        app.handle_input(AppInput::MoveRight, 0, 24, 80);
        let actions = app.handle_input(AppInput::Enter, 0, 24, 80);

        assert!(actions
            .iter()
            .any(|action| matches!(action, AppAction::StartDiskScan { .. })));
        assert!(actions
            .iter()
            .any(|action| matches!(action, AppAction::StartPortsScan { .. })));
        let review = app.interaction.cleanup_review.as_ref().unwrap();
        assert!(review.execution.is_some());
        let execution = app.cleanup_execution().unwrap();
        assert_eq!(execution.moved_count(), 1);
        assert!(app.interaction.cleanup_selections.is_empty());

        app.handle_input(AppInput::Enter, 0, 24, 80);
        assert!(app.interaction.cleanup_review.is_none());
    }

    #[test]
    fn cleanup_review_cannot_confirm_when_every_target_is_on_hold() {
        let fixture = cleanup_fixture(ByteCount::Exact(100));
        let mut app = AppController::new();
        app.startup();
        app.set_observed_at(T0);
        app.set_mount_table(Some(test_mount_table()));
        add_artifacts_and_complete(&mut app, vec![fixture.artifact.clone()]);
        app.interaction.tab = AppTab::Storage;
        select_cleanup_target(&mut app, &fixture.artifact);

        app.handle_input(AppInput::OpenCleanupReview, 0, 24, 80);
        assert_eq!(
            app.interaction
                .cleanup_review
                .as_ref()
                .unwrap()
                .report
                .movable_count(),
            0
        );
        let lines = crate::ui::cleanup_review_text_lines(&app.snapshot(), 80).join("\n");
        assert!(lines.contains("Move unavailable - all selected items are on hold"));

        app.handle_input(AppInput::MoveRight, 0, 24, 80);
        app.handle_input(AppInput::Enter, 0, 24, 80);

        assert!(app.interaction.cleanup_review.is_some());
        assert!(app.cleanup_execution().is_none());
    }

    #[test]
    fn cleanup_review_invalidates_confirmation_when_the_target_changes() {
        let fixture = cleanup_fixture(ByteCount::Exact(100));
        let mut app = cleanup_app(
            &fixture,
            PortsOutcome::Success {
                listeners: Vec::new(),
            },
        );
        app.handle_input(AppInput::OpenCleanupReview, 0, 24, 80);
        assert!(!app.snapshot().cleanup_review_stale);

        std::fs::remove_dir_all(&fixture.target).unwrap();

        assert!(app.snapshot().cleanup_review_stale);
        let lines = crate::ui::cleanup_review_text_lines(&app.snapshot(), 80).join("\n");
        assert!(lines.contains("confirmation is stale"));
        app.handle_input(AppInput::MoveRight, 0, 24, 80);
        app.handle_input(AppInput::Enter, 0, 24, 80);
        assert!(app.interaction.cleanup_review.is_some());
        assert!(app.cleanup_execution().is_none());

        app.handle_input(AppInput::OpenCleanupReview, 0, 24, 80);
        let review = app.interaction.cleanup_review.as_ref().unwrap();
        assert_eq!(review.focus, CleanupReviewFocus::Cancel);
        assert_eq!(review.report.movable_count(), 0);
        assert!(!app.snapshot().cleanup_review_stale);
    }

    #[test]
    fn cleanup_review_shows_the_hold_and_move_example_without_free_space_guarantee() {
        const GIB: u64 = 1024 * 1024 * 1024;
        let live = cleanup_fixture(ByteCount::Exact(72 * GIB / 10));
        let movable = cleanup_fixture(ByteCount::Exact(41 * GIB / 10));
        let mut app = AppController::new();
        app.startup();
        app.set_observed_at(T0);
        app.set_mount_table(Some(test_mount_table()));
        add_artifacts_and_complete(
            &mut app,
            vec![live.artifact.clone(), movable.artifact.clone()],
        );
        let mut live_listener = listener(5173, None);
        live_listener.project_boundary = Some(live.project.clone());
        app.handle_ports_result(
            1,
            PortsOutcome::Success {
                listeners: vec![live_listener],
            },
            T0,
        );
        app.interaction.tab = AppTab::Storage;
        select_cleanup_target(&mut app, &live.artifact);
        select_cleanup_target(&mut app, &movable.artifact);

        app.handle_input(AppInput::OpenCleanupReview, 0, 24, 80);
        let text = crate::ui::cleanup_review_text_lines(&app.snapshot(), 104).join("\n");

        assert!(text.contains("2 selected - 1 movable - 1 on hold"));
        assert!(text.contains("4.1 GiB will move to Trash"));
        assert!(text.contains("Free space may stay the same until Trash is emptied"));
        assert!(text.contains(&format!("MOVE {}", movable.target.display())));
        assert!(text.contains(&format!("HOLD {}", live.target.display())));
        assert!(text.contains("4.1 GiB"));
        assert!(text.contains("7.2 GiB"));
        assert!(text.contains("A new listener was detected after selection"));
    }

    #[test]
    fn changing_filters_keeps_a_matching_selection_visible() {
        let mut app = AppController::new();
        app.startup();
        let mut first = artifact("/repo/app/target", None, ByteCount::Exact(200), 0);
        first.kind = ArtifactKind::BuildOutput;
        let dependency = artifact("/repo/app/node_modules", None, ByteCount::Exact(100), 0);
        add_artifacts_and_complete(&mut app, vec![first, dependency.clone()]);
        app.interaction.tab = AppTab::Storage;
        app.interaction.storage_kind_filters =
            vec![ArtifactKind::Dependencies, ArtifactKind::BuildOutput];
        app.interaction.selection_key = Some(artifact_key(&dependency.path));
        app.interaction.scroll = 1;

        app.handle_input(AppInput::ToggleFilterMode, 0, 24, 80);
        app.handle_input(AppInput::SearchChar('2'), 0, 24, 80);

        assert_eq!(
            app.interaction.storage_kind_filters,
            vec![ArtifactKind::Dependencies]
        );
        assert_eq!(app.interaction.scroll, 0);
    }

    #[test]
    fn storage_detail_does_not_open_the_hidden_filter_modal() {
        let mut app = AppController::new();
        app.interaction.tab = AppTab::Storage;
        app.interaction.detail_key = Some("detail".to_string());

        let actions = app.handle_input(AppInput::ToggleFilterMode, 0, 24, 80);

        assert!(actions.is_empty());
        assert!(!app.interaction.filter_modal);
    }

    #[test]
    fn filter_modal_toggles_multiple_conditions_without_losing_selection_key() {
        let mut app = AppController::new();
        app.startup();
        let first = artifact("/repo/app/node_modules", None, ByteCount::Exact(100), 0);
        let mut second = artifact("/repo/app/target", None, ByteCount::Exact(200), 0);
        second.kind = ArtifactKind::BuildOutput;
        add_artifacts_and_complete(&mut app, vec![first.clone(), second]);
        app.interaction.tab = AppTab::Storage;
        app.interaction.selection_key = Some(artifact_key(&first.path));

        app.handle_input(AppInput::ToggleFilterMode, 0, 24, 80);
        assert!(app.interaction.filter_modal);
        app.handle_input(AppInput::SearchChar('1'), 0, 24, 80);
        assert_eq!(
            app.interaction.storage_kind_filters,
            vec![ArtifactKind::Dependencies]
        );
        assert_eq!(
            app.interaction.selection_key,
            Some(artifact_key(&first.path))
        );
        app.handle_input(AppInput::SearchChar('1'), 0, 24, 80);
        assert!(app.interaction.storage_kind_filters.is_empty());
        app.handle_input(AppInput::Enter, 0, 24, 80);
        assert!(!app.interaction.filter_modal);
    }

    #[test]
    fn ports_selection_scrolls_when_it_reaches_the_last_visible_row() {
        let mut app = AppController::new();
        app.startup();
        let listeners = (0..40)
            .map(|index| {
                let mut item = listener(3000 + index, None);
                item.key.pid = index as u32 + 1;
                item.key.start_token = format!("start-{index}");
                item
            })
            .collect();
        app.handle_ports_result(1, PortsOutcome::Success { listeners }, T0);
        app.interaction.tab = AppTab::Ports;
        app.interaction.selection_key = app.current_port_keys().first().cloned();

        app.handle_input(AppInput::PageDown, 0, 24, 80);
        assert_eq!(
            app.interaction.selection_key,
            app.current_port_keys().get(16).cloned()
        );
        assert_eq!(app.interaction.scroll, 16);
        app.interaction.selection_key = app.current_port_keys().first().cloned();
        app.interaction.scroll = 0;

        for _ in 0..16 {
            app.handle_input(AppInput::MoveDown, 0, 24, 80);
        }

        assert_eq!(app.interaction.scroll, 1);

        app.handle_input(AppInput::PageDown, 0, 24, 80);
        assert_eq!(
            app.interaction.selection_key,
            app.current_port_keys().get(32).cloned()
        );
        assert_eq!(app.interaction.scroll, 32);
    }

    #[test]
    fn port_sorts_are_deterministic_and_keep_missing_values_last() {
        let mut newest = listener(9000, None);
        newest.key.pid = 3;
        newest.key.start_token = "c".to_string();
        newest.started_at = Measurement::complete(T0 + Duration::from_secs(100));
        let mut oldest = listener(1000, None);
        oldest.key.pid = 2;
        oldest.key.start_token = "b".to_string();
        oldest.started_at = Measurement::complete(T0);
        let mut unknown = listener(5000, None);
        unknown.key.pid = 1;
        unknown.key.start_token = "a".to_string();
        unknown.started_at = Measurement::unknown();

        for input in [
            vec![newest.clone(), unknown.clone(), oldest.clone()],
            vec![oldest.clone(), newest.clone(), unknown.clone()],
        ] {
            let mut uptime = input.clone();
            sort_listeners(&mut uptime, PortSort::UptimeDescending);
            assert_eq!(
                uptime.iter().map(|item| item.key.port).collect::<Vec<_>>(),
                vec![1000, 9000, 5000]
            );

            let mut pid = input.clone();
            sort_listeners(&mut pid, PortSort::PidAscending);
            assert_eq!(
                pid.iter().map(|item| item.key.pid).collect::<Vec<_>>(),
                vec![1, 2, 3]
            );

            let mut port = input;
            sort_listeners(&mut port, PortSort::PortAscending);
            assert_eq!(
                port.iter().map(|item| item.key.port).collect::<Vec<_>>(),
                vec![1000, 5000, 9000]
            );
        }
    }

    #[test]
    fn overlay_scrolling_stops_at_the_end() {
        let mut app = AppController::new();
        app.handle_input(AppInput::ShowHelp, 0, 24, 80);
        for _ in 0..100 {
            app.handle_input(AppInput::MoveDown, 0, 24, 80);
        }
        let max_scroll = app.overlay_max_scroll(24, 80);
        assert_eq!(app.interaction.overlay_scroll, max_scroll);
    }

    #[test]
    fn direct_tab_keys_open_unfiltered_lists() {
        let mut app = AppController::new();
        app.interaction.tab = AppTab::Storage;
        app.interaction.storage_kind_filters = vec![ArtifactKind::Dependencies];
        app.interaction.search = "node".to_string();
        app.interaction.detail_key = Some("detail".to_string());

        app.handle_input(AppInput::OpenTab(AppTab::Ports), 0, 24, 80);

        assert_eq!(app.interaction.tab, AppTab::Ports);
        assert!(app.interaction.storage_kind_filters.is_empty());
        assert_eq!(app.interaction.detail_key, None);
        assert_eq!(app.interaction.search, "node".to_string());
    }

    #[test]
    fn resize_redraws_without_changing_selection_or_filters() {
        let mut app = AppController::new();
        app.interaction.tab = AppTab::Storage;
        app.interaction.selection_key = Some("selected".to_string());
        app.interaction.storage_kind_filters = vec![ArtifactKind::Dependencies];

        let actions = app.handle_input(AppInput::Resize, 0, 18, 60);

        assert!(matches!(actions.first(), Some(AppAction::Render(_))));
        assert_eq!(app.interaction.selection_key, Some("selected".to_string()));
        assert_eq!(
            app.interaction.storage_kind_filters,
            vec![ArtifactKind::Dependencies]
        );
    }

    #[test]
    fn resize_keeps_a_selected_port_visible() {
        let mut app = AppController::new();
        app.startup();
        let listeners = (0..20)
            .map(|index| {
                let mut item = listener(3000 + index, None);
                item.key.pid = index as u32 + 1;
                item.key.start_token = format!("start-{index}");
                item
            })
            .collect();
        app.handle_ports_result(1, PortsOutcome::Success { listeners }, T0);
        app.interaction.tab = AppTab::Ports;
        let keys = app.current_port_keys();
        app.interaction.selection_key = keys.get(15).cloned();
        app.interaction.scroll = 0;

        app.handle_input(AppInput::Resize, 0, 10, 60);

        assert_eq!(app.interaction.scroll, 15);
    }

    #[test]
    fn diagnostics_and_help_close_back_to_the_previous_screen_state() {
        let mut app = AppController::new();
        app.interaction.tab = AppTab::Storage;
        app.interaction.selection_key = Some("selected".to_string());
        app.interaction.scroll = 3;

        app.handle_input(AppInput::ShowDiagnostics, 0, 24, 80);
        assert!(app.interaction.diagnostics_open);
        app.handle_input(AppInput::Escape, 0, 24, 80);
        assert!(!app.interaction.diagnostics_open);
        assert_eq!(app.interaction.tab, AppTab::Storage);
        assert_eq!(app.interaction.selection_key, Some("selected".to_string()));
        assert_eq!(app.interaction.scroll, 3);

        app.handle_input(AppInput::ShowHelp, 0, 24, 80);
        assert!(app.interaction.help_open);
        app.handle_input(AppInput::Escape, 0, 24, 80);
        assert!(!app.interaction.help_open);
    }

    #[test]
    fn disk_partial_does_not_change_ports_state() {
        let mut app = AppController::new();
        app.startup();
        app.handle_ports_result(
            1,
            PortsOutcome::Success {
                listeners: vec![listener(8080, None)],
            },
            T0,
        );
        let before = app.runtime.ports.clone();
        app.handle_disk_event(DiskWorkerEvent::Completed {
            generation: 1,
            completion: DiskWorkerCompletion::Partial {
                issues: vec![IssueDetail {
                    source: IssueSource::Storage,
                    operation: "test".to_string(),
                    subject: IssueSubject::System("test"),
                    cause: IssueCause::PermissionDenied,
                    impact: "missing data".to_string(),
                }],
            },
        });

        assert_eq!(app.runtime.ports, before);
    }

    #[test]
    fn cleanup_result_keeps_unknown_selected_for_fresh_confirmation_without_repeating_success() {
        let moved = cleanup_fixture(ByteCount::Exact(100));
        let unknown = cleanup_fixture(ByteCount::Exact(200));
        let failed = cleanup_fixture(ByteCount::Exact(300));
        let held = cleanup_fixture(ByteCount::Exact(400));
        let mut app = cleanup_outcome_app(vec![
            moved.artifact.clone(),
            unknown.artifact.clone(),
            failed.artifact.clone(),
            held.artifact.clone(),
        ]);
        for selection in &mut app.interaction.cleanup_selections {
            if selection.path == held.artifact.path {
                selection.artifact_identity = None;
            }
        }
        let before = UNKNOWN_OUTCOME_EXECUTIONS.load(std::sync::atomic::Ordering::SeqCst);

        app.handle_input(AppInput::OpenCleanupReview, 0, 24, 80);
        app.handle_input(AppInput::MoveRight, 0, 24, 80);
        app.handle_input(AppInput::Enter, 0, 24, 80);

        assert_eq!(
            UNKNOWN_OUTCOME_EXECUTIONS.load(std::sync::atomic::Ordering::SeqCst),
            before + 1
        );
        let lines = crate::ui::cleanup_review_text_lines(&app.snapshot(), 100).join("\n");
        assert!(lines.contains("1 moved - 1 held - 1 failed - 1 unknown"));
        assert!(lines.contains("MOVED"));
        assert!(lines.contains("UNKNOWN"));
        assert!(lines.contains("FAILED"));
        assert!(lines.contains("HELD"));
        assert_eq!(app.interaction.cleanup_selections.len(), 3);
        assert!(app
            .interaction
            .cleanup_selections
            .iter()
            .any(|selection| selection.path == unknown.artifact.path));
        assert!(app
            .interaction
            .cleanup_selections
            .iter()
            .all(|selection| selection.path != moved.artifact.path));

        app.handle_input(AppInput::Enter, 0, 24, 80);
        let ports_request = app.runtime.ports_request;
        app.handle_ports_result(
            ports_request,
            PortsOutcome::Success {
                listeners: Vec::new(),
            },
            T0,
        );
        app.handle_input(AppInput::OpenCleanupReview, 0, 24, 80);
        let review = app.interaction.cleanup_review.as_ref().unwrap();
        assert_eq!(review.report.items.len(), 3);
        assert!(review
            .report
            .items
            .iter()
            .all(|item| item.selection.path != moved.artifact.path));

        app.handle_input(AppInput::MoveRight, 0, 24, 80);
        app.handle_input(AppInput::Enter, 0, 24, 80);
        assert_eq!(
            UNKNOWN_OUTCOME_EXECUTIONS.load(std::sync::atomic::Ordering::SeqCst),
            before + 2
        );
    }

    #[test]
    fn cleanup_result_separates_moved_size_from_unchanged_free_space_and_updates_listeners() {
        let fixture = cleanup_fixture(ByteCount::Exact(100));
        let mut app = cleanup_outcome_app(vec![fixture.artifact.clone()]);
        app.volume = Some(crate::volume::volume_usage_from_blocks(100, 50, 50, 1));

        app.handle_input(AppInput::OpenCleanupReview, 0, 24, 80);
        app.handle_input(AppInput::MoveRight, 0, 24, 80);
        app.handle_input(AppInput::Enter, 0, 24, 80);
        assert!(app.volume.is_none());

        app.volume = Some(crate::volume::volume_usage_from_blocks(100, 50, 50, 1));
        let request_id = app.runtime.ports_request;
        let mut reappeared = listener(5876, None);
        reappeared.key.pid = 4321;
        reappeared.key.start_token = "restarted".to_string();
        app.handle_ports_result(
            request_id,
            PortsOutcome::Success {
                listeners: vec![reappeared],
            },
            T0,
        );

        let lines = crate::ui::cleanup_review_text_lines(&app.snapshot(), 100).join("\n");
        assert!(lines.contains("Moved size: 100 B"));
        assert!(lines.contains("Available space: 50 B → 50 B (+0 B)"));
        assert!(lines.contains("Listeners: updated after cleanup"));
        assert_eq!(
            app.runtime.ports.value().map(|listeners| listeners.len()),
            Some(1)
        );
    }

    #[test]
    fn cleanup_execution_remeasures_the_volume_immediately_before_moving() {
        let fixture = cleanup_fixture(ByteCount::Exact(100));
        let mut app = cleanup_outcome_app(vec![fixture.artifact.clone()]);
        app.set_volume_path(PathBuf::from("/"));
        app.volume = Some(crate::volume::volume_usage_from_blocks(1, 1, 1, 1));

        app.handle_input(AppInput::OpenCleanupReview, 0, 24, 80);
        app.handle_input(AppInput::MoveRight, 0, 24, 80);
        app.handle_input(AppInput::Enter, 0, 24, 80);

        let before = app
            .interaction
            .cleanup_review
            .as_ref()
            .and_then(|review| review.volume_before_execution.as_ref())
            .unwrap();
        assert_ne!(before.total, ByteCount::Exact(1));
    }

    #[test]
    fn cleanup_result_survives_remeasurement_failure() {
        let fixture = cleanup_fixture(ByteCount::Exact(100));
        let mut app = cleanup_outcome_app(vec![fixture.artifact.clone()]);

        app.handle_input(AppInput::OpenCleanupReview, 0, 24, 80);
        app.handle_input(AppInput::MoveRight, 0, 24, 80);
        app.handle_input(AppInput::Enter, 0, 24, 80);
        let generation = app.runtime.disk_generation;
        app.handle_disk_event(DiskWorkerEvent::Completed {
            generation,
            completion: DiskWorkerCompletion::Failure { issues: Vec::new() },
        });

        let lines = crate::ui::cleanup_review_text_lines(&app.snapshot(), 100).join("\n");
        assert!(lines.contains("MOVED"));
        assert!(lines
            .contains("Available space: remeasurement unavailable; item results are unchanged"));
    }

    fn stoppable_listener() -> (std::net::TcpListener, Listener) {
        let socket = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let mut item = listener(socket.local_addr().unwrap().port(), None);
        item.key.pid = std::process::id();
        item.key.start_token = "stable-test-start".to_string();
        item.owner_uid = Some(unsafe { libc::geteuid() });
        item.process_name = Some("ghost-test".to_string());
        item.working_directory =
            Measurement::complete(std::env::current_dir().unwrap().canonicalize().unwrap());
        item.started_at = Measurement::complete(SystemTime::now());
        (socket, item)
    }

    fn fake_process_stop_executor(
        target: &ProcessStopTarget,
        _mount_table: Option<&MountTable>,
        executed_at: SystemTime,
    ) -> ProcessStopExecutionReport {
        ProcessStopExecutionReport {
            target: target.clone(),
            executed_at,
            status: crate::process_stop::ProcessStopExecutionStatus::Signaled,
            post_state: crate::process_stop::ProcessPostState::Exited,
        }
    }

    fn process_stop_app(listener: Listener) -> AppController {
        let mut app = AppController::new();
        app.startup();
        app.set_observed_at(T0);
        app.set_process_stop_executor(fake_process_stop_executor);
        app.handle_ports_result(
            1,
            PortsOutcome::Success {
                listeners: vec![listener.clone()],
            },
            T0,
        );
        app.interaction.tab = AppTab::Ports;
        app.interaction.selection_key = Some(listener_key(&listener));
        app
    }

    #[test]
    fn process_stop_review_starts_on_cancel_and_cancel_executes_nothing() {
        let (_socket, item) = stoppable_listener();
        let mut app = process_stop_app(item);

        app.handle_input(AppInput::OpenProcessStopReview, 0, 24, 80);
        let review = app.interaction.process_stop_review.as_ref().unwrap();
        assert_eq!(review.focus, ProcessStopReviewFocus::Cancel);
        assert!(matches!(review.phase, ProcessStopReviewPhase::Confirmation));
        let lines = crate::ui::process_stop_review_text_lines(&app.snapshot(), 80).join("\n");
        assert!(lines.contains("Cancel"));
        assert!(lines.contains("SIGTERM is requested once"));

        app.handle_input(AppInput::Enter, 0, 24, 80);

        assert!(app.interaction.process_stop_review.is_none());
    }

    #[test]
    fn process_stop_confirmation_executes_once_and_shows_result_before_closing() {
        let (_socket, item) = stoppable_listener();
        let mut app = process_stop_app(item);

        app.handle_input(AppInput::OpenProcessStopReview, 0, 24, 80);
        app.handle_input(AppInput::MoveRight, 0, 24, 80);
        app.handle_input(AppInput::Enter, 0, 24, 80);

        let review = app.interaction.process_stop_review.as_ref().unwrap();
        assert!(matches!(review.phase, ProcessStopReviewPhase::Result(_)));
        let lines = crate::ui::process_stop_review_text_lines(&app.snapshot(), 80).join("\n");
        assert!(lines.contains("SIGTERM was requested once"));
        assert!(lines.contains("Current state: process exited"));
        assert!(lines.contains("No additional stop was attempted"));

        app.handle_input(AppInput::Enter, 0, 24, 80);
        assert!(app.interaction.process_stop_review.is_none());
    }

    #[test]
    fn process_stop_unavailable_identity_never_executes() {
        let (_socket, mut item) = stoppable_listener();
        item.started_at = Measurement::unknown();
        let mut app = process_stop_app(item);

        app.handle_input(AppInput::OpenProcessStopReview, 0, 24, 80);
        let review = app.interaction.process_stop_review.as_ref().unwrap();
        assert!(matches!(
            review.phase,
            ProcessStopReviewPhase::Unavailable(_)
        ));
        let lines = crate::ui::process_stop_review_text_lines(&app.snapshot(), 80).join("\n");
        assert!(lines.contains("No process was signaled"));

        app.handle_input(AppInput::Enter, 0, 24, 80);
        assert!(app.interaction.process_stop_review.is_none());
    }

    #[test]
    fn process_stop_uses_the_open_detail_instead_of_a_changed_search_selection() {
        let (_detail_socket, detailed) = stoppable_listener();
        let mut searched = detailed.clone();
        searched.key.port = detailed.key.port.wrapping_add(1);
        searched.key.start_token = format!("{}-searched", detailed.key.start_token);
        let mut app = process_stop_app(detailed.clone());
        app.handle_ports_result(
            1,
            PortsOutcome::Success {
                listeners: vec![detailed.clone(), searched.clone()],
            },
            T0,
        );
        app.interaction.detail_key = Some(listener_key(&detailed));
        app.interaction.selection_key = Some(listener_key(&searched));

        app.handle_input(AppInput::OpenProcessStopReview, 0, 24, 80);

        let review = app.interaction.process_stop_review.as_ref().unwrap();
        assert_eq!(
            review.target.as_ref().map(|target| &target.endpoint),
            Some(&detailed.key)
        );
    }
}
