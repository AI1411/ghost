use super::*;

impl AppController {
    pub(super) fn reset_filters(&mut self) -> Vec<AppAction> {
        if self.is_overlay_open()
            || self.interaction.search_editing
            || self.interaction.filter_modal
            || self.interaction.detail_key.is_some()
            || self.interaction.tab == AppTab::Overview
        {
            return Vec::new();
        }
        self.interaction.search.clear();
        match self.interaction.tab {
            AppTab::Storage => {
                self.interaction.storage_kind_filters.clear();
                self.interaction.storage_state_filters.clear();
            }
            AppTab::Ports => {
                self.interaction.port_key_filter = None;
                self.interaction.exact_port = None;
            }
            AppTab::Overview => unreachable!(),
        }
        self.interaction.scroll = 0;
        self.align_selection_scroll();
        vec![AppAction::Render(Box::new(self.snapshot()))]
    }

    pub(super) fn handle_start_search(&mut self) -> Vec<AppAction> {
        if self.interaction.tab == AppTab::Storage
            && self.interaction.storage_view == StorageView::Changes
        {
            self.interaction.detail_key = None;
            self.interaction.detail_scroll = 0;
        }
        self.interaction.search_editing = true;
        self.interaction.search_edit = self.interaction.search.clone();
        vec![AppAction::Render(Box::new(self.snapshot()))]
    }

    pub(super) fn handle_toggle_filter_mode(&mut self) -> Vec<AppAction> {
        if matches!(
            self.interaction.storage_view,
            StorageView::Projects | StorageView::Changes
        ) || self.interaction.tab != AppTab::Storage
            || self.interaction.detail_key.is_some()
        {
            return Vec::new();
        }
        self.interaction.filter_modal = !self.interaction.filter_modal;
        vec![AppAction::Render(Box::new(self.snapshot()))]
    }

    pub(super) fn handle_cycle_sort(&mut self) -> Vec<AppAction> {
        match self.interaction.tab {
            AppTab::Storage
                if matches!(
                    self.interaction.storage_view,
                    StorageView::Projects | StorageView::Changes
                ) =>
            {
                return Vec::new()
            }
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

    pub(super) fn handle_search_char(&mut self, character: char) -> Vec<AppAction> {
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

    pub(super) fn handle_search_backspace(&mut self) -> Vec<AppAction> {
        if !self.interaction.search_editing {
            return Vec::new();
        }
        self.interaction.search_edit.pop();
        vec![AppAction::Render(Box::new(self.snapshot()))]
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
