use super::*;
use crate::domain::{ByteCount, Completeness};
use crate::runtime::DiskScanStatus;
use std::cmp::Reverse;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Goal {
    pub(crate) text: String,
    pub(crate) editing: bool,
    pub(crate) scroll: usize,
}

impl Goal {
    pub(crate) fn bytes(&self) -> Option<u64> {
        conditions::bytes(self.text.trim()).filter(|n| *n > 0)
    }

    pub(crate) fn capacity(height: usize) -> usize {
        height.saturating_sub(8).max(1)
    }
}

impl AppController {
    pub(super) fn open_goal(&mut self) -> Vec<AppAction> {
        let state = &self.interaction;
        if state.tab != AppTab::Storage
            || state.detail_key.is_some()
            || self.is_overlay_open()
            || state.search_editing
            || state.filter_modal
            || !matches!(
                state.storage_view,
                StorageView::Artifacts | StorageView::Project { .. }
            )
        {
            return Vec::new();
        }
        self.interaction.goal = Some(Goal {
            text: String::new(),
            editing: true,
            scroll: 0,
        });
        vec![AppAction::Render(Box::new(self.snapshot()))]
    }

    pub(super) fn handle_goal(&mut self, input: AppInput, height: usize) -> Vec<AppAction> {
        if input == AppInput::Escape {
            self.interaction.goal = None;
            return vec![AppAction::Render(Box::new(self.snapshot()))];
        }
        let mut goal = self.interaction.goal.clone().unwrap();
        if goal.editing {
            match input {
                AppInput::SearchChar(ch) if !ch.is_control() && goal.text.len() < 32 => {
                    goal.text.push(ch)
                }
                AppInput::SearchBackspace => {
                    goal.text.pop();
                }
                AppInput::Enter if goal.bytes().is_some() => goal.editing = false,
                _ => {}
            }
        } else {
            let page = Goal::capacity(height);
            let end = self
                .snapshot()
                .suggestions(goal.bytes().unwrap())
                .map_or(0, |s| s.items.len().saturating_sub(page));
            let start = goal.scroll.min(end);
            goal.scroll = match input {
                AppInput::MoveUp => start.saturating_sub(1),
                AppInput::MoveDown => (start + 1).min(end),
                AppInput::PageUp => start.saturating_sub(page),
                AppInput::PageDown => (start + page).min(end),
                AppInput::Home => 0,
                AppInput::End => end,
                AppInput::Enter => {
                    goal.editing = true;
                    0
                }
                _ => start,
            };
        }
        self.interaction.goal = Some(goal);
        vec![AppAction::Render(Box::new(self.snapshot()))]
    }
}

pub(crate) struct Suggestions<'a> {
    pub items: Vec<&'a Artifact>,
    pub total: u64,
}

impl RenderSnapshot {
    pub(crate) fn suggestions(&self, target: u64) -> Option<Suggestions<'_>> {
        if !matches!(
            self.disk,
            DiskScanStatus::Success { .. } | DiskScanStatus::Partial { .. }
        ) {
            return None;
        }
        let Observation::Success {
            value: listeners, ..
        } = &self.ports
        else {
            return None;
        };
        if listeners.iter().any(|listener| {
            listener.project_boundary.is_none()
                && (listener.working_directory.value.is_none()
                    || listener.working_directory.completeness != Completeness::Complete)
        }) {
            return None;
        }
        let mounts = self.goal_mounts.as_ref()?;
        let mut ranked: Vec<_> = self
            .visible_artifacts()
            .into_iter()
            .filter_map(|row| {
                let item = &row.artifact;
                let ByteCount::Exact(bytes) = item.size else {
                    return None;
                };
                let modified = item.latest_modified.value?;
                let boundary = item.project_boundary.as_deref()?;
                if bytes == 0
                    || item.shared_files
                    || row.live
                    || row.time_partial
                    || modified > self.observed_at
                    || !cleanup_candidate(item)
                    || listeners.iter().any(|l| {
                        l.working_directory.value.as_ref().is_some_and(|path| {
                            path.starts_with(&item.path)
                                || (l.project_boundary.is_none() && path.starts_with(boundary))
                        })
                    })
                {
                    return None;
                }
                Some((row.signals.old.is_none(), Reverse(bytes), modified, item))
            })
            .collect();
        ranked.sort_by_key(|&(recent, size, modified, item)| (recent, size, modified, &item.path));
        let mut result = Suggestions {
            items: Vec::new(),
            total: 0,
        };
        for (_, Reverse(bytes), _, item) in ranked {
            if result.total >= target {
                break;
            }
            // Reject remote mounts from the scan's table before any metadata lookup.
            if !crate::trash::supported_local_mount(&item.path, Some(mounts)) {
                continue;
            }
            let selection = crate::cleanup::capture_selection(item, self.observed_at);
            if crate::cleanup::verify_cleanup_decision(&selection, &self.ports, Some(mounts))
                != crate::cleanup::CleanupDecision::Candidate
            {
                continue;
            }
            result.total = result.total.saturating_add(bytes);
            result.items.push(item);
        }
        Some(result)
    }
}
