pub(crate) fn wrapped_help(width: usize) -> Vec<String> {
    help_text_lines()
        .iter()
        .flat_map(|line| crate::display::wrap_cells(line, width))
        .collect()
}

pub fn help_text_lines() -> Vec<String> {
    vec![
        "HELP".to_string(),
        String::new(),
        "KEYS".to_string(),
        "  q / Ctrl-C quit".to_string(),
        "  Tab or 1/2/3 move between Overview, Storage, and Ports".to_string(),
        "  Up/Down/PgUp/PgDn move selection or scroll details".to_string(),
        "  Home/End first/last result or top/bottom of text".to_string(),
        "  Enter open detail or commit search".to_string(),
        "  Enter again in Storage detail: directory sizes; Esc up one level".into(),
        "  Esc close detail/help/diagnostics, clear search, or return".to_string(),
        "  r rescan storage and listeners".to_string(),
        "  / search; typing q or digits while editing enters text".to_string(),
        "  b set/update Storage baseline after scan, B clear, d toggle changes".into(),
        "  g toggle projects in Storage; Enter items, Esc return".to_string(),
        "  t enter a Storage target (10GiB); suggest only, never select".into(),
        "  f edit Storage kind/state filters".to_string(),
        "  / Storage artifacts: combine text with size:>1GiB age:>90d".into(),
        "  Shift+R reset search and filters in Storage or Ports".to_string(),
        "  s cycle sorting in Storage or Ports".to_string(),
        "  h show changes across all ports since launch (reliable observations)".into(),
        "  Space select/unselect a dependency or build output for later cleanup review".to_string(),
        "  v view all selected items; Space unselect, Esc return to list".to_string(),
        "  c review selected cleanup targets; Cancel is selected first".to_string(),
        "  x review stopping the selected listener; Cancel is selected first".to_string(),
        "  p jump between related listeners and project storage; Esc return".to_string(),
        "  i show scan scope, failures, times, and recovery guidance".to_string(),
        "  ? show this help".to_string(),
        String::new(),
        "LABELS".to_string(),
        "  LIVE    related to a currently listening process".to_string(),
        "  OLD     latest modification is at least 60 days old".to_string(),
        "  LARGE   measured size is at least 1 GiB".to_string(),
        "  PARTIAL some size or timestamp data is missing".to_string(),
        "  SHARED  hard-linked files are shared with another artifact".to_string(),
        "  DETACHED listener process has no controlling terminal".to_string(),
        "  STALE   latest listener refresh failed; older data is shown".to_string(),
        String::new(),
        "Partial or failed acquisition never turns unknown values into exact values. Press r to retry acquisition.".to_string(),
    ]
}
