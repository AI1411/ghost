use super::*;
use crate::display::cell_width;

pub(super) fn key_hints(snapshot: &RenderSnapshot, width: usize) -> String {
    let mut line = String::new();
    for hint in hints(snapshot) {
        let separator = if line.is_empty() { "" } else { " · " };
        if cell_width(&line) + cell_width(separator) + cell_width(hint) > width {
            if line.is_empty() {
                return truncate_cells(hint, width);
            }
            break;
        }
        line.push_str(separator);
        line.push_str(hint);
    }
    line
}

fn hints(snapshot: &RenderSnapshot) -> Vec<&'static str> {
    let state = &snapshot.interaction;
    if let Some(tree) = state
        .breakdown
        .as_ref()
        .filter(|_| !state.help_open && !state.diagnostics_open)
    {
        let mut hints = vec!["Esc back"];
        if !tree.current().children.is_empty() {
            hints.extend(["Enter open", "Up/Down move", "Home/End first/last"]);
        }
        hints.extend(["i diagnostics", "? help"]);
        return hints;
    }
    if let Some(review) = &state.process_stop_review {
        return match review.phase {
            ProcessStopReviewPhase::Confirmation => vec![
                "Esc back",
                "Left/Right choose",
                "Enter confirm choice",
                "Up/Down scroll",
            ],
            _ => vec!["Esc close", "Enter close", "Up/Down scroll"],
        };
    }
    if let Some(review) = &state.cleanup_review {
        return if review.execution.is_some() {
            vec!["Esc close", "Enter close", "Up/Down scroll"]
        } else if snapshot.cleanup_review_stale || review.report.movable_count() == 0 {
            vec!["Esc back", "c verify again", "Up/Down scroll"]
        } else {
            vec![
                "Esc back",
                "Left/Right choose",
                "Enter confirm choice",
                "c verify again",
                "Up/Down scroll",
            ]
        };
    }
    if state.help_open || state.diagnostics_open || state.history_open {
        return vec!["Esc close", "Up/Down scroll", "Home/End top/bottom"];
    }
    if state.search_editing {
        return vec!["Enter apply", "Esc cancel", "Backspace delete"];
    }
    if state.filter_modal {
        return vec!["1-7 toggle", "Enter close", "Esc close"];
    }
    if let Some(goal) = &state.goal {
        return if goal.editing {
            vec!["Esc back", "Enter suggest", "Backspace delete"]
        } else {
            vec![
                "Esc back",
                "Enter edit",
                "Up/Down scroll",
                "Home/End top/bottom",
            ]
        };
    }
    if state.selected_cursor.is_some() {
        return if state.cleanup_selections.is_empty() {
            vec!["Esc back"]
        } else {
            vec!["Esc back", "Space unselect", "c review", "Up/Down move"]
        };
    }
    if state.detail_key.is_some() {
        if snapshot.detail_breakdown().is_some() {
            return vec![
                "Esc back",
                "Enter breakdown",
                "Up/Down scroll",
                "Home/End top/bottom",
            ];
        }
        if snapshot.related_project().is_some() {
            return vec![
                "Esc back",
                "p storage",
                "Up/Down scroll",
                "Home/End top/bottom",
            ];
        }
        return vec![
            "Esc back",
            "Up/Down scroll",
            "Home/End top/bottom",
            "? help",
        ];
    }
    let mut keys = Vec::new();
    match state.tab {
        AppTab::Overview if state.search.is_empty() => {
            keys.push("Enter breakdown");
            if !matches!(snapshot.ports, Observation::Stale { .. })
                && snapshot.overview.selected_largest().is_some_and(|largest| {
                    snapshot.artifacts.iter().any(|row| {
                        row.artifact.path == largest.path && !row.related_listeners.is_empty()
                    })
                })
            {
                keys.push("p related ports");
            }
            keys.push("Tab switch");
        }
        AppTab::Overview => {
            if !overview_search_rows(snapshot).is_empty() {
                keys.push("Enter detail");
            }
            keys.push("Esc clear search");
        }
        AppTab::Storage if state.storage_view == crate::app::StorageView::Changes => {
            if snapshot.changes().iter().any(|row| {
                state
                    .selection_key
                    .as_ref()
                    .is_none_or(|key| row.key() == *key)
            }) {
                keys.push("Enter detail");
            }
            keys.extend(["d items", "r rescan", "B clear"]);
            if matches!(
                snapshot.disk,
                DiskScanStatus::Success { .. } | DiskScanStatus::Partial { .. }
            ) {
                keys.push("b reset baseline");
            }
        }
        AppTab::Storage if state.storage_view == crate::app::StorageView::Projects => {
            if snapshot.project_rows().iter().any(|row| {
                state
                    .selection_key
                    .as_ref()
                    .is_none_or(|key| row.key() == *key)
            }) {
                keys.push("Enter items");
            }
            keys.push("g all items");
            if !state.cleanup_selections.is_empty() {
                keys.extend(["v selected", "c review"]);
            }
        }
        AppTab::Storage => {
            let selected = snapshot.visible_artifacts().into_iter().find(|row| {
                state
                    .selection_key
                    .as_ref()
                    .is_none_or(|key| artifact_key(&row.artifact.path) == *key)
            });
            if let Some(item) = selected {
                if !item.related_listeners.is_empty()
                    && !matches!(snapshot.ports, Observation::Stale { .. })
                {
                    keys.push("p related ports");
                }
                keys.push("Enter detail");
                if cleanup_candidate(&item.artifact) {
                    keys.push(
                        if state
                            .cleanup_selections
                            .iter()
                            .any(|entry| entry.path == item.artifact.path)
                        {
                            "Space unselect"
                        } else {
                            "Space select"
                        },
                    );
                }
            }
            if !state.cleanup_selections.is_empty() {
                keys.extend(["v selected", "c review"]);
            }
            keys.push(
                if matches!(state.storage_view, crate::app::StorageView::Project { .. }) {
                    "Esc back"
                } else {
                    "g projects"
                },
            );
            keys.extend(["t target", "f filter", "s sort"]);
        }
        AppTab::Ports => {
            let present = snapshot.ports.value().is_some_and(|listeners| {
                listeners.iter().any(|listener| {
                    state
                        .selection_key
                        .as_ref()
                        .is_none_or(|key| listener_key(listener) == *key)
                        && state.matches_listener(listener)
                })
            });
            if present {
                keys.push("Enter detail");
                if snapshot.related_project().is_some() {
                    keys.push("p storage");
                }
                if !matches!(snapshot.ports, Observation::Stale { .. }) {
                    keys.push("x stop review");
                }
            }
            if state
                .ports_return
                .last()
                .is_some_and(|origin| state.search.is_empty() || state.search == origin.search)
            {
                keys.push("Esc back");
            } else if !state.search.is_empty() {
                keys.push("Esc clear search");
            } else if state.exact_port.is_some() {
                keys.push("Esc all ports");
            }
            keys.extend(["h history", "s sort"]);
        }
    }
    keys.extend(["/ search", "? help", "q quit"]);
    keys
}
