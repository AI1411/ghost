use super::*;

impl AppController {
    pub(super) fn handle_process_stop_review_input(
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
    pub(super) fn open_process_stop_review(&mut self) -> Vec<AppAction> {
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
}
