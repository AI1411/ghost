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
}
