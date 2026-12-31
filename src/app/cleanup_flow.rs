use super::*;

impl AppController {
    pub(super) fn handle_selected_input(
        &mut self,
        input: AppInput,
        cursor: usize,
        height: usize,
    ) -> Vec<AppAction> {
        let selections = &mut self.interaction.cleanup_selections;
        let last = selections.len().saturating_sub(1);
        let cursor = cursor.min(last);
        self.interaction.selected_cursor = match input {
            AppInput::MoveUp => Some(cursor.saturating_sub(1)),
            AppInput::MoveDown => Some((cursor + 1).min(last)),
            AppInput::PageUp => Some(cursor.saturating_sub(storage_list_capacity(height))),
            AppInput::PageDown => Some(
                cursor
                    .saturating_add(storage_list_capacity(height))
                    .min(last),
            ),
            AppInput::Home => Some(0),
            AppInput::End => Some(last),
            AppInput::ToggleCleanupSelection if !selections.is_empty() => {
                selections.remove(cursor);
                Some(cursor.min(selections.len().saturating_sub(1)))
            }
            AppInput::ShowSelected | AppInput::Escape => None,
            AppInput::OpenCleanupReview => return self.open_cleanup_review(),
            AppInput::Resize => Some(cursor),
            _ => return Vec::new(),
        };
        vec![AppAction::Render(Box::new(self.snapshot()))]
    }

    pub(super) fn verify_cleanup(&self) -> CleanupVerificationReport {
        verify_cleanup_selections(
            &self.interaction.cleanup_selections,
            &self.runtime.ports,
            self.mount_table.as_ref(),
            self.observed_at_override.unwrap_or_else(SystemTime::now),
        )
    }

    pub(super) fn cleanup_review_stale(&self) -> bool {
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

    pub(super) fn start_remeasurement(&mut self, now_ms: u64) -> Vec<AppAction> {
        self.artifacts_in_generation.clear();
        self.volume = None;
        self.ports_scheduler.scan_started(now_ms);
        reduce(&mut self.runtime, RuntimeEvent::RescanRequested)
            .into_iter()
            .filter_map(effect_action)
            .collect()
    }

    pub(super) fn handle_cleanup_review_input(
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
    pub(super) fn handle_toggle_cleanup_selection(&mut self) -> Vec<AppAction> {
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

    pub(super) fn open_cleanup_review(&mut self) -> Vec<AppAction> {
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
}
