use super::*;

impl AppController {
    pub fn open_port(&mut self, port: u16) {
        self.switch_tab(AppTab::Ports);
        self.interaction.exact_port = Some(port);
        self.interaction.selection_key = self.current_port_keys().first().cloned();
    }

    pub(super) fn switch_tab(&mut self, tab: AppTab) {
        self.interaction.selected_cursor = None;
        self.interaction.tab = tab;
        self.interaction.storage_view = StorageView::Artifacts;
        self.interaction.selected_category = None;
        self.interaction.storage_kind_filters.clear();
        self.interaction.storage_state_filters.clear();
        self.interaction.filter_modal = false;
        self.interaction.diagnostics_open = false;
        self.interaction.help_open = false;
        self.interaction.history_open = false;
        self.interaction.cleanup_review = None;
        self.interaction.process_stop_review = None;
        self.interaction.overlay_scroll = 0;
        self.interaction.selection_key = None;
        self.interaction.scroll = 0;
        self.interaction.detail_key = None;
        self.interaction.detail_scroll = 0;
        self.interaction.exact_port = None;
        self.interaction.port_key_filter = None;
        self.interaction.ports_return.clear();
        self.missing_listener = None;
        if self.interaction.tab == AppTab::Ports {
            self.interaction.selection_key = self.current_port_keys().first().cloned();
        }
    }

    pub(super) fn overlay_max_scroll(
        &self,
        viewport_height: usize,
        viewport_width: usize,
    ) -> usize {
        crate::ui::overlay_layout(&self.snapshot(), viewport_width, viewport_height)
            .map_or(0, |layout| layout.max_scroll)
    }

    pub(super) fn detail_max_scroll(&self, viewport_height: usize, viewport_width: usize) -> usize {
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
                } else if self.interaction.storage_view == StorageView::Changes {
                    snapshot.change_detail(key, viewport_width).len()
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

    pub(super) fn current_related_port_keys(&self) -> Vec<String> {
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
                let visible = snapshot.visible_artifacts();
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

    pub(super) fn current_port_keys(&self) -> Vec<String> {
        let mut listeners = self
            .runtime
            .ports
            .value()
            .map(|listeners| listeners.to_vec())
            .unwrap_or_default();
        sort_listeners(&mut listeners, self.interaction.port_sort);
        let mut keys = listeners
            .iter()
            .filter(|listener| self.interaction.matches_listener(listener))
            .map(listener_key)
            .collect::<Vec<_>>();
        if let Some(missing) = &self.missing_listener {
            keys.push(listener_key(missing));
        }
        keys
    }

    pub(super) fn selected_port_listener(&self) -> Option<Listener> {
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

    pub(super) fn selected_storage_artifact(&self) -> Option<Artifact> {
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

    pub(super) fn current_storage_keys(&self) -> Vec<String> {
        let snapshot = self.snapshot();
        if self.interaction.storage_view == StorageView::Changes {
            return snapshot.changes().iter().map(|row| row.key()).collect();
        }
        if self.interaction.storage_view == StorageView::Projects {
            return snapshot
                .project_rows()
                .iter()
                .map(|row| row.key())
                .collect();
        }
        snapshot
            .visible_artifacts()
            .into_iter()
            .map(|item| artifact_key(&item.artifact.path))
            .collect()
    }

    pub(super) fn align_selection_scroll(&mut self) {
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

    pub(super) fn current_list_len(&self) -> usize {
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
    fn save_origin(&mut self, listener: Option<Listener>) {
        self.interaction.ports_return.push(PortsReturnState {
            tab: self.interaction.tab,
            storage_view: self.interaction.storage_view.clone(),
            exact_port: self.interaction.exact_port,
            port_key_filter: self.interaction.port_key_filter.clone(),
            listener,
            search: self.interaction.search.clone(),
            selected_category: self.interaction.selected_category,
            storage_kind_filters: self.interaction.storage_kind_filters.clone(),
            storage_state_filters: self.interaction.storage_state_filters.clone(),
            selection_key: self.interaction.selection_key.clone(),
            scroll: self.interaction.scroll,
            detail_key: self.interaction.detail_key.clone(),
            detail_scroll: self.interaction.detail_scroll,
        });
    }

    pub(super) fn handle_jump_to_ports(&mut self) -> Vec<AppAction> {
        if self.interaction.tab == AppTab::Ports {
            let snapshot = self.snapshot();
            let Some(listener) = snapshot.related_project() else {
                return Vec::new();
            };
            let Some(path) = listener.project_boundary.clone() else {
                return Vec::new();
            };
            if self.interaction.detail_key.is_none() {
                self.interaction.selection_key = Some(listener_key(listener));
            }
            self.save_origin(Some(listener.clone()));
            self.interaction.tab = AppTab::Storage;
            self.interaction.exact_port = None;
            self.interaction.port_key_filter = None;
            self.interaction.detail_key = None;
            self.interaction.detail_scroll = 0;
            self.missing_listener = None;
            self.change_storage_view(StorageView::Project {
                path,
                list_query: None,
                scroll: 0,
            });
            return vec![AppAction::Render(Box::new(self.snapshot()))];
        }
        if matches!(self.interaction.tab, AppTab::Overview | AppTab::Storage)
            && !matches!(self.runtime.ports, Observation::Stale { .. })
        {
            let related = self.current_related_port_keys();
            if !related.is_empty() {
                self.save_origin(None);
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

    pub(super) fn handle_boundary(
        &mut self,
        end: bool,
        height: usize,
        width: usize,
    ) -> Vec<AppAction> {
        if self.interaction.search_editing || self.interaction.filter_modal {
            return Vec::new();
        }
        if self.is_overlay_open() {
            self.interaction.overlay_scroll = if end {
                self.overlay_max_scroll(height, width)
            } else {
                0
            };
        } else if self.interaction.detail_key.is_some() {
            self.interaction.detail_scroll = if end {
                self.detail_max_scroll(height, width)
            } else {
                0
            };
        } else {
            let keys = match self.interaction.tab {
                AppTab::Storage => self.current_storage_keys(),
                AppTab::Ports => self.current_port_keys(),
                AppTab::Overview if !self.interaction.active_search().is_empty() => {
                    overview_search_rows(&self.snapshot())
                        .iter()
                        .map(|row| row.key().to_owned())
                        .collect()
                }
                AppTab::Overview => return Vec::new(),
            };
            if keys.is_empty() {
                return Vec::new();
            }
            let index = if end { keys.len() - 1 } else { 0 };
            self.interaction.selection_key = Some(keys[index].clone());
            let capacity = match self.interaction.tab {
                AppTab::Storage => storage_list_capacity(height),
                AppTab::Ports => ports_list_capacity(height),
                AppTab::Overview => list_capacity(height),
            };
            self.interaction.scroll = (index + 1).saturating_sub(capacity);
        }
        vec![AppAction::Render(Box::new(self.snapshot()))]
    }

    pub(super) fn handle_vertical_move(
        &mut self,
        input: AppInput,
        viewport_height: usize,
        viewport_width: usize,
    ) -> Vec<AppAction> {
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

    pub(super) fn handle_page_move(
        &mut self,
        input: AppInput,
        viewport_height: usize,
        viewport_width: usize,
    ) -> Vec<AppAction> {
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
            crate::ui::storage_list_layout(&self.snapshot(), viewport_width, viewport_height).1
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
            if self.interaction.tab == AppTab::Ports || next < self.interaction.scroll {
                self.interaction.scroll = next;
            } else if next >= self.interaction.scroll + page {
                self.interaction.scroll = next + 1 - page;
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

    pub(super) fn handle_enter(&mut self) -> Vec<AppAction> {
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
                self.save_origin(None);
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
        } else if self.interaction.tab == AppTab::Ports && self.interaction.detail_key.is_none() {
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
        } else if let Some(tree) = self.snapshot().detail_breakdown() {
            self.interaction.breakdown = Some(tree);
        } else if self.interaction.tab == AppTab::Storage && self.interaction.detail_key.is_none() {
            let keys = self.current_storage_keys();
            let selected = match self.interaction.selection_key.as_ref() {
                Some(key) if keys.contains(key) => Some(key.clone()),
                Some(_) => None,
                None => keys.first().cloned(),
            };
            let Some(selected) = selected else {
                return Vec::new();
            };
            if self.interaction.storage_view == StorageView::Projects {
                self.open_project(&selected);
            } else {
                self.interaction.detail_key = Some(selected);
                self.interaction.detail_scroll = 0;
            }
        } else {
            return Vec::new();
        }
        vec![AppAction::Render(Box::new(self.snapshot()))]
    }

    pub(super) fn handle_escape(&mut self) -> Vec<AppAction> {
        if self.interaction.filter_modal {
            self.interaction.filter_modal = false;
            return vec![AppAction::Render(Box::new(self.snapshot()))];
        }
        if self.interaction.diagnostics_open
            || self.interaction.help_open
            || self.interaction.history_open
        {
            self.interaction.history_open = false;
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
        if self.interaction.tab == AppTab::Storage {
            if let StorageView::Project {
                path,
                list_query: Some(query),
                scroll,
            } = self.interaction.storage_view.clone()
            {
                let key = format!("project:{}", artifact_key(&path));
                self.change_storage_view(StorageView::Projects);
                self.interaction.search = query;
                let keys = self.current_storage_keys();
                if let Some(index) = keys.iter().position(|visible| visible == &key) {
                    self.interaction.selection_key = Some(key);
                    self.interaction.scroll = scroll.min(index);
                }
                return vec![AppAction::Render(Box::new(self.snapshot()))];
            }
        }
        let should_restore = self
            .interaction
            .ports_return
            .last()
            .is_some_and(|return_state| {
                self.interaction.search.is_empty()
                    || (return_state.tab != AppTab::Ports
                        && self.interaction.search == return_state.search)
            });
        if should_restore {
            if let Some(return_state) = self.interaction.ports_return.pop() {
                self.interaction.tab = return_state.tab;
                self.interaction.storage_view = return_state.storage_view;
                self.interaction.search = return_state.search;
                self.interaction.selected_category = return_state.selected_category;
                self.interaction.storage_kind_filters = return_state.storage_kind_filters;
                self.interaction.storage_state_filters = return_state.storage_state_filters;
                self.interaction.selection_key = return_state.selection_key;
                self.interaction.scroll = return_state.scroll;
                self.interaction.detail_key = return_state.detail_key;
                self.interaction.detail_scroll = return_state.detail_scroll;
                self.interaction.port_key_filter = return_state.port_key_filter;
                self.interaction.exact_port = return_state.exact_port;
                self.missing_listener = return_state.listener.filter(|old| {
                    !self
                        .runtime
                        .ports
                        .value()
                        .is_some_and(|rows| rows.iter().any(|row| row.key == old.key))
                });
                return vec![AppAction::Render(Box::new(self.snapshot()))];
            }
        }
        if !self.interaction.search.is_empty() {
            self.interaction.search.clear();
            self.interaction.selection_key = None;
            self.interaction.scroll = 0;
            return vec![AppAction::Render(Box::new(self.snapshot()))];
        }
        if self.interaction.exact_port.is_some() {
            self.switch_tab(AppTab::Ports);
            return vec![AppAction::Render(Box::new(self.snapshot()))];
        }
        Vec::new()
    }
}
