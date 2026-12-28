use super::*;

impl AppController {
    pub(super) fn switch_tab(&mut self, tab: AppTab) {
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

    pub(super) fn overlay_max_scroll(&self, viewport_height: usize, viewport_width: usize) -> usize {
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
}
