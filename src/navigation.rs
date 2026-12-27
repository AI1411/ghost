use std::collections::BTreeSet;

use crate::app::AppTab;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SortOrder {
    SizeDescending,
    OldestFirst,
    PathAscending,
    PortAscending,
    UptimeDescending,
    PidAscending,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScreenConditions {
    pub search_input: String,
    pub committed_search: String,
    pub filters: BTreeSet<String>,
    pub sort: Option<SortOrder>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailState {
    pub key: String,
    pub missing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenState {
    pub tab: AppTab,
    pub conditions: ScreenConditions,
    pub selection_key: Option<String>,
    pub scroll: usize,
    pub detail: Option<DetailState>,
}

impl ScreenState {
    pub fn list(tab: AppTab) -> Self {
        Self {
            tab,
            conditions: ScreenConditions::default(),
            selection_key: None,
            scroll: 0,
            detail: None,
        }
    }

    pub fn detail(tab: AppTab, key: String) -> Self {
        Self {
            tab,
            conditions: ScreenConditions::default(),
            selection_key: None,
            scroll: 0,
            detail: Some(DetailState {
                key,
                missing: false,
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavigationState {
    pub current: ScreenState,
    pub history: Vec<ScreenState>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavigationKey {
    Number(u8),
    Enter,
    Escape,
    Up,
    Down,
    PageUp,
    PageDown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavigationOutcome {
    Changed,
    OpenDetail(String),
    Restored(ScreenState),
    Ignored,
}

impl Default for NavigationState {
    fn default() -> Self {
        Self::new()
    }
}

impl NavigationState {
    pub fn new() -> Self {
        Self {
            current: ScreenState::list(AppTab::Overview),
            history: Vec::new(),
        }
    }

    pub fn direct_tab(&mut self, tab: AppTab) -> NavigationOutcome {
        self.current = ScreenState::list(tab);
        self.history.clear();
        NavigationOutcome::Changed
    }

    pub fn drill_down(&mut self, key: String) -> NavigationOutcome {
        let tab = self.current.tab;
        self.history.push(self.current.clone());
        self.current = ScreenState::detail(tab, key.clone());
        NavigationOutcome::OpenDetail(key)
    }

    pub fn handle_key(&mut self, key: NavigationKey, visible_keys: &[String]) -> NavigationOutcome {
        match key {
            NavigationKey::Number(1) => self.direct_tab(AppTab::Overview),
            NavigationKey::Number(2) => self.direct_tab(AppTab::Storage),
            NavigationKey::Number(3) => self.direct_tab(AppTab::Ports),
            NavigationKey::Enter => {
                if self.current.detail.is_some() {
                    return NavigationOutcome::Ignored;
                }
                let Some(key) = self.current.selection_key.clone() else {
                    return NavigationOutcome::Ignored;
                };
                if !visible_keys.contains(&key) {
                    return NavigationOutcome::Ignored;
                }
                self.drill_down(key)
            }
            NavigationKey::Escape => self.escape(),
            NavigationKey::Up | NavigationKey::Down => {
                if self.current.detail.is_some() || visible_keys.is_empty() {
                    return NavigationOutcome::Ignored;
                }
                let current = self
                    .current
                    .selection_key
                    .as_ref()
                    .and_then(|key| visible_keys.iter().position(|visible| visible == key));
                let next = match (key, current) {
                    (NavigationKey::Down, None) => 0,
                    (NavigationKey::Up, None) => visible_keys.len() - 1,
                    (NavigationKey::Down, Some(index)) => (index + 1).min(visible_keys.len() - 1),
                    (NavigationKey::Up, Some(index)) => index.saturating_sub(1),
                    _ => unreachable!(),
                };
                self.current.selection_key = Some(visible_keys[next].clone());
                NavigationOutcome::Changed
            }
            NavigationKey::PageUp | NavigationKey::PageDown => {
                if self.current.detail.is_some() {
                    return NavigationOutcome::Ignored;
                }
                if key == NavigationKey::PageUp {
                    self.current.scroll = self.current.scroll.saturating_sub(10);
                } else {
                    self.current.scroll = self.current.scroll.saturating_add(10);
                }
                NavigationOutcome::Changed
            }
            _ => NavigationOutcome::Ignored,
        }
    }

    pub fn escape(&mut self) -> NavigationOutcome {
        if let Some(previous) = self.history.pop() {
            self.current = previous.clone();
            return NavigationOutcome::Restored(previous);
        }
        if !self.current.conditions.search_input.is_empty() {
            self.current.conditions.search_input.clear();
            return NavigationOutcome::Changed;
        }
        if !self.current.conditions.committed_search.is_empty() {
            self.current.conditions.committed_search.clear();
            return NavigationOutcome::Changed;
        }
        NavigationOutcome::Ignored
    }

    pub fn refresh_detail_availability(&mut self, available_keys: &[String]) {
        if let Some(detail) = &mut self.current.detail {
            detail.missing = !available_keys.contains(&detail.key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[test]
    fn number_keys_open_tabs_from_all_items_with_fresh_conditions() {
        let mut navigation = NavigationState::new();
        navigation.current.conditions.committed_search = "node".to_string();
        navigation.current.selection_key = Some("a".to_string());
        navigation.current.scroll = 8;

        assert_eq!(
            navigation.handle_key(NavigationKey::Number(2), &keys(&["a"])),
            NavigationOutcome::Changed
        );
        assert_eq!(navigation.current.tab, AppTab::Storage);
        assert!(navigation.current.conditions.committed_search.is_empty());
        assert_eq!(navigation.current.selection_key, None);
        assert_eq!(navigation.current.scroll, 0);

        assert_eq!(
            navigation.handle_key(NavigationKey::Number(3), &keys(&["a"])),
            NavigationOutcome::Changed
        );
        assert_eq!(navigation.current.tab, AppTab::Ports);
        assert_eq!(
            navigation.handle_key(NavigationKey::Number(1), &keys(&["a"])),
            NavigationOutcome::Changed
        );
        assert_eq!(navigation.current.tab, AppTab::Overview);
    }

    #[test]
    fn enter_and_escape_restore_the_original_row_and_scroll() {
        let mut navigation = NavigationState::new();
        let visible = keys(&["alpha", "beta", "gamma"]);
        navigation.handle_key(NavigationKey::Down, &visible);
        navigation.handle_key(NavigationKey::Down, &visible);
        navigation.current.scroll = 7;

        let opened = navigation.handle_key(NavigationKey::Enter, &visible);
        assert_eq!(opened, NavigationOutcome::OpenDetail("beta".to_string()));
        assert_eq!(navigation.current.detail.as_ref().unwrap().key, "beta");

        let restored = navigation.handle_key(NavigationKey::Escape, &visible);
        match restored {
            NavigationOutcome::Restored(screen) => {
                assert_eq!(screen.selection_key.as_deref(), Some("beta"));
                assert_eq!(screen.scroll, 7);
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
        assert!(navigation.current.detail.is_none());
    }

    #[test]
    fn multiple_drilldowns_unwind_in_reverse_order() {
        let mut navigation = NavigationState::new();
        let visible = keys(&["one", "two"]);
        navigation.handle_key(NavigationKey::Down, &visible);
        navigation.drill_down("one".to_string());
        navigation.drill_down("nested".to_string());

        assert!(matches!(
            navigation.escape(),
            NavigationOutcome::Restored(_)
        ));
        assert_eq!(navigation.current.detail.as_ref().unwrap().key, "one");
        assert!(matches!(
            navigation.escape(),
            NavigationOutcome::Restored(_)
        ));
        assert!(navigation.current.detail.is_none());
    }

    #[test]
    fn empty_lists_do_not_select_or_open_details() {
        let mut navigation = NavigationState::new();
        assert_eq!(
            navigation.handle_key(NavigationKey::Down, &[]),
            NavigationOutcome::Ignored
        );
        assert_eq!(
            navigation.handle_key(NavigationKey::Enter, &[]),
            NavigationOutcome::Ignored
        );
    }

    #[test]
    fn missing_detail_target_is_not_replaced_by_another_row() {
        let mut navigation = NavigationState::new();
        navigation.drill_down("selected".to_string());
        navigation.refresh_detail_availability(&keys(&["other"]));

        let detail = navigation.current.detail.as_ref().unwrap();
        assert_eq!(detail.key, "selected");
        assert!(detail.missing);

        navigation.refresh_detail_availability(&keys(&["selected", "other"]));
        assert!(!navigation.current.detail.as_ref().unwrap().missing);
    }

    #[test]
    fn escape_clears_input_before_committed_search_when_not_drilled_down() {
        let mut navigation = NavigationState::new();
        navigation.current.conditions.search_input = "editing".to_string();
        navigation.current.conditions.committed_search = "committed".to_string();

        assert_eq!(navigation.escape(), NavigationOutcome::Changed);
        assert!(navigation.current.conditions.search_input.is_empty());
        assert_eq!(navigation.current.conditions.committed_search, "committed");
        assert_eq!(navigation.escape(), NavigationOutcome::Changed);
        assert!(navigation.current.conditions.committed_search.is_empty());
    }
}
