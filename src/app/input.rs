use super::*;

impl AppController {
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
}

fn toggle_filter_value<T: PartialEq + Ord>(values: &mut Vec<T>, value: T) {
    if let Some(index) = values.iter().position(|item| *item == value) {
        values.remove(index);
    } else {
        values.push(value);
        values.sort();
    }
}
