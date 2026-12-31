use crossterm::event::{KeyCode, KeyModifiers};

use crate::app::{AppInput, AppTab};

pub(crate) fn map_input(
    code: KeyCode,
    modifiers: KeyModifiers,
    search_editing: bool,
    filter_modal: bool,
    overlay_open: bool,
) -> AppInput {
    if search_editing {
        return match code {
            KeyCode::Enter => AppInput::Enter,
            KeyCode::Esc => AppInput::Escape,
            KeyCode::Backspace => AppInput::SearchBackspace,
            KeyCode::Char(character) => AppInput::SearchChar(character),
            _ => AppInput::Other,
        };
    }
    if filter_modal {
        return match code {
            KeyCode::Enter => AppInput::Enter,
            KeyCode::Esc => AppInput::Escape,
            KeyCode::Char('f') => AppInput::ToggleFilterMode,
            KeyCode::Char(character) => AppInput::SearchChar(character),
            _ => AppInput::Other,
        };
    }
    match code {
        KeyCode::Home => return AppInput::Home,
        KeyCode::End => return AppInput::End,
        _ => {}
    }
    if code == KeyCode::Char('h') {
        return AppInput::ShowPortHistory;
    }
    if overlay_open {
        return match code {
            KeyCode::Char('q') => AppInput::Quit,
            KeyCode::Char('c') if modifiers.contains(KeyModifiers::CONTROL) => AppInput::Quit,
            KeyCode::Char('c') => AppInput::OpenCleanupReview,
            KeyCode::Enter => AppInput::Enter,
            KeyCode::Esc => AppInput::Escape,
            KeyCode::Char('r') => AppInput::Rescan,
            KeyCode::Char('i') => AppInput::ShowDiagnostics,
            KeyCode::Char('?') => AppInput::ShowHelp,
            KeyCode::Char('1') => AppInput::OpenTab(AppTab::Overview),
            KeyCode::Char('2') => AppInput::OpenTab(AppTab::Storage),
            KeyCode::Char('3') => AppInput::OpenTab(AppTab::Ports),
            KeyCode::Up => AppInput::MoveUp,
            KeyCode::Down => AppInput::MoveDown,
            KeyCode::Left => AppInput::MoveLeft,
            KeyCode::Right => AppInput::MoveRight,
            KeyCode::PageUp => AppInput::PageUp,
            KeyCode::PageDown => AppInput::PageDown,
            _ => AppInput::Other,
        };
    }
    match code {
        KeyCode::Char('q') => AppInput::Quit,
        KeyCode::Char('c') if modifiers.contains(KeyModifiers::CONTROL) => AppInput::Quit,
        KeyCode::Char('c') => AppInput::OpenCleanupReview,
        KeyCode::Char('x') => AppInput::OpenProcessStopReview,
        KeyCode::Char('r') => AppInput::Rescan,
        KeyCode::Char('p') => AppInput::JumpToPorts,
        KeyCode::Char('/') => AppInput::StartSearch,
        KeyCode::Char('R') => AppInput::ResetFilters,
        KeyCode::Char('f') => AppInput::ToggleFilterMode,
        KeyCode::Char('b') => AppInput::SetBaseline,
        KeyCode::Char('B') => AppInput::ClearBaseline,
        KeyCode::Char('d') => AppInput::ToggleChanges,
        KeyCode::Char('g') => AppInput::ToggleProjects,
        KeyCode::Char('t') => AppInput::ShowGoal,
        KeyCode::Char('s') => AppInput::CycleSort,
        KeyCode::Char(' ') => AppInput::ToggleCleanupSelection,
        KeyCode::Char('v') => AppInput::ShowSelected,
        KeyCode::Char('i') => AppInput::ShowDiagnostics,
        KeyCode::Char('?') => AppInput::ShowHelp,
        KeyCode::Char('1') => AppInput::OpenTab(AppTab::Overview),
        KeyCode::Char('2') => AppInput::OpenTab(AppTab::Storage),
        KeyCode::Char('3') => AppInput::OpenTab(AppTab::Ports),
        KeyCode::Tab => AppInput::NextTab,
        KeyCode::Backspace => AppInput::SearchBackspace,
        KeyCode::Up => AppInput::MoveUp,
        KeyCode::Down => AppInput::MoveDown,
        KeyCode::Left => AppInput::MoveLeft,
        KeyCode::Right => AppInput::MoveRight,
        KeyCode::PageUp => AppInput::PageUp,
        KeyCode::PageDown => AppInput::PageDown,
        KeyCode::Enter => AppInput::Enter,
        KeyCode::Esc => AppInput::Escape,
        KeyCode::Char(character) => AppInput::SearchChar(character),
        _ => AppInput::Other,
    }
}

#[cfg(test)]
mod tests {
    use crossterm::event::KeyModifiers;

    use super::*;

    #[test]
    fn boundaries_are_available_in_lists_and_overlays_but_not_editors() {
        for (code, input) in [
            (KeyCode::Home, AppInput::Home),
            (KeyCode::End, AppInput::End),
        ] {
            let map = |search, filter, overlay| {
                map_input(code, KeyModifiers::empty(), search, filter, overlay)
            };
            assert_eq!(map(false, false, false), input);
            assert_eq!(map(false, false, true), input);
            assert_eq!(map(true, false, false), AppInput::Other);
            assert_eq!(map(false, true, false), AppInput::Other);
        }
    }

    #[test]
    fn search_editing_treats_commands_and_digits_as_text() {
        assert_eq!(
            map_input(
                KeyCode::Char('q'),
                KeyModifiers::empty(),
                true,
                false,
                false
            ),
            AppInput::SearchChar('q')
        );
        assert_eq!(
            map_input(
                KeyCode::Char('5'),
                KeyModifiers::empty(),
                true,
                false,
                false
            ),
            AppInput::SearchChar('5')
        );
        assert_eq!(
            map_input(
                KeyCode::Char('p'),
                KeyModifiers::empty(),
                true,
                false,
                false
            ),
            AppInput::SearchChar('p')
        );
    }

    #[test]
    fn slash_starts_search_outside_editing() {
        assert_eq!(
            map_input(
                KeyCode::Char('/'),
                KeyModifiers::empty(),
                false,
                false,
                false
            ),
            AppInput::StartSearch
        );
    }

    #[test]
    fn space_toggles_cleanup_selection_outside_search_editing() {
        assert_eq!(
            map_input(
                KeyCode::Char(' '),
                KeyModifiers::empty(),
                false,
                false,
                false
            ),
            AppInput::ToggleCleanupSelection
        );
        assert_eq!(
            map_input(
                KeyCode::Char(' '),
                KeyModifiers::empty(),
                true,
                false,
                false
            ),
            AppInput::SearchChar(' ')
        );
    }

    #[test]
    fn filter_and_sort_keys_are_commands_outside_search_editing() {
        assert_eq!(
            map_input(
                KeyCode::Char('f'),
                KeyModifiers::empty(),
                false,
                false,
                false
            ),
            AppInput::ToggleFilterMode
        );
        assert_eq!(
            map_input(
                KeyCode::Char('s'),
                KeyModifiers::empty(),
                false,
                false,
                false
            ),
            AppInput::CycleSort
        );
    }

    #[test]
    fn cleanup_review_and_arrow_keys_are_commands_outside_search_editing() {
        assert_eq!(
            map_input(
                KeyCode::Char('c'),
                KeyModifiers::empty(),
                false,
                false,
                false
            ),
            AppInput::OpenCleanupReview
        );
        assert_eq!(
            map_input(
                KeyCode::Char('x'),
                KeyModifiers::empty(),
                false,
                false,
                false
            ),
            AppInput::OpenProcessStopReview
        );
        assert_eq!(
            map_input(
                KeyCode::Char('c'),
                KeyModifiers::CONTROL,
                false,
                false,
                false
            ),
            AppInput::Quit
        );
        assert_eq!(
            map_input(KeyCode::Left, KeyModifiers::empty(), false, false, false),
            AppInput::MoveLeft
        );
        assert_eq!(
            map_input(KeyCode::Right, KeyModifiers::empty(), false, false, false),
            AppInput::MoveRight
        );
        assert_eq!(
            map_input(KeyCode::Enter, KeyModifiers::empty(), false, false, true),
            AppInput::Enter
        );
    }
}
