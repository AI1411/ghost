use super::*;

impl AppController {
    pub fn handle_input(
        &mut self,
        input: AppInput,
        now_ms: u64,
        viewport_height: usize,
        viewport_width: usize,
    ) -> Vec<AppAction> {
        if self.interaction.breakdown.is_some() {
            match input {
                AppInput::Rescan | AppInput::OpenTab(_) | AppInput::NextTab => {
                    self.interaction.breakdown = None;
                }
                AppInput::ShowHelp | AppInput::ShowDiagnostics | AppInput::Quit => {}
                _ if self.is_overlay_open() => {}
                _ => return self.handle_breakdown(input, viewport_height),
            }
        }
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
        if self.interaction.goal.is_some() && input != AppInput::Quit {
            return self.handle_goal(input, viewport_height);
        }
        if let Some(cursor) = self.interaction.selected_cursor {
            if !matches!(
                input,
                AppInput::Quit | AppInput::OpenTab(_) | AppInput::NextTab
            ) {
                return self.handle_selected_input(input, cursor, viewport_height);
            }
        }
        if self.is_overlay_open() && input == AppInput::Enter {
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
            AppInput::StartSearch => self.handle_start_search(),
            AppInput::ResetFilters => self.reset_filters(),

            AppInput::JumpToPorts => self.handle_jump_to_ports(),

            AppInput::ToggleCleanupSelection => self.handle_toggle_cleanup_selection(),
            AppInput::ShowSelected => {
                if self.interaction.tab != AppTab::Storage
                    || self.interaction.detail_key.is_some()
                    || self.interaction.search_editing
                    || self.interaction.filter_modal
                    || self.is_overlay_open()
                    || self.interaction.cleanup_selections.is_empty()
                {
                    return Vec::new();
                }
                self.interaction.selected_cursor = Some(0);
                vec![AppAction::Render(Box::new(self.snapshot()))]
            }

            AppInput::OpenCleanupReview => self.open_cleanup_review(),

            AppInput::OpenProcessStopReview => self.open_process_stop_review(),

            AppInput::MoveLeft | AppInput::MoveRight => Vec::new(),
            AppInput::ShowDiagnostics => {
                self.interaction.history_open = false;
                self.interaction.diagnostics_open = !self.interaction.diagnostics_open;
                self.interaction.help_open = false;
                self.interaction.overlay_scroll = 0;
                vec![AppAction::Render(Box::new(self.snapshot()))]
            }
            AppInput::ShowHelp => {
                self.interaction.history_open = false;
                self.interaction.help_open = !self.interaction.help_open;
                self.interaction.diagnostics_open = false;
                self.interaction.overlay_scroll = 0;
                vec![AppAction::Render(Box::new(self.snapshot()))]
            }
            AppInput::ShowPortHistory => {
                if self.interaction.tab != AppTab::Ports || self.interaction.search_editing {
                    return Vec::new();
                }
                self.interaction.history_open = !self.interaction.history_open;
                self.interaction.help_open = false;
                self.interaction.diagnostics_open = false;
                self.interaction.overlay_scroll = 0;
                vec![AppAction::Render(Box::new(self.snapshot()))]
            }
            AppInput::ToggleFilterMode => self.handle_toggle_filter_mode(),

            AppInput::SetBaseline | AppInput::ClearBaseline | AppInput::ToggleChanges => {
                self.handle_comparison(input)
            }
            AppInput::ToggleProjects => self.toggle_projects(),
            AppInput::ShowGoal => self.open_goal(),
            AppInput::CycleSort => self.handle_cycle_sort(),

            AppInput::SearchChar(character) => self.handle_search_char(character),

            AppInput::SearchBackspace => self.handle_search_backspace(),

            AppInput::MoveUp | AppInput::MoveDown => {
                self.handle_vertical_move(input, viewport_height, viewport_width)
            }

            AppInput::PageUp | AppInput::PageDown => {
                self.handle_page_move(input, viewport_height, viewport_width)
            }
            AppInput::Home | AppInput::End => {
                self.handle_boundary(input == AppInput::End, viewport_height, viewport_width)
            }

            AppInput::Enter => self.handle_enter(),

            AppInput::Escape => self.handle_escape(),

            AppInput::Resize => {
                self.align_selection_scroll();
                vec![AppAction::Render(Box::new(self.snapshot()))]
            }
            AppInput::Other => Vec::new(),
        }
    }
}
