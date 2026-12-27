use crossterm::event::KeyCode;
use ratatui::{backend::TestBackend, Terminal};

#[test]
fn ratatui_and_crossterm_versions_are_compatible() {
    let backend = TestBackend::new(80, 24);
    let terminal = Terminal::new(backend).expect("test backend initializes");
    let key = KeyCode::Char('q');

    assert_eq!(terminal.size().expect("size").width, 80);
    assert_eq!(key, KeyCode::Char('q'));
}
