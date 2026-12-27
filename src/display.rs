use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub fn sanitize_bytes(bytes: &[u8]) -> String {
    sanitize_text(&String::from_utf8_lossy(bytes))
}

pub fn sanitize_text(text: &str) -> String {
    let mut output = String::new();
    for character in text.chars() {
        match character {
            '\x1b' => output.push_str("\\x1b"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            '\0' => output.push_str("\\x00"),
            character if character.is_control() => {
                output.push_str(&format!("\\u{{{:x}}}", character as u32));
            }
            character => output.push(character),
        }
    }
    output
}

pub fn cell_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

pub fn truncate_cells(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if cell_width(text) <= width {
        return text.to_string();
    }
    if width == 1 {
        return "…".to_string();
    }

    let mut output = String::new();
    let mut used = 0;
    for cluster in text.graphemes(true) {
        let cluster_width = cell_width(cluster);
        if used + cluster_width > width - 1 {
            break;
        }
        output.push_str(cluster);
        used += cluster_width;
    }
    output.push('…');
    output
}

pub fn truncate_cells_middle(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(text) <= width {
        return text.to_string();
    }
    if width == 1 {
        return "…".to_string();
    }

    let available = width - 1;
    let head_budget = available.div_ceil(2);
    let tail_budget = available - head_budget;
    let graphemes = text.graphemes(true).collect::<Vec<_>>();
    let mut head = String::new();
    let mut head_width = 0;
    for grapheme in &graphemes {
        let width_of_grapheme = UnicodeWidthStr::width(*grapheme);
        if head_width + width_of_grapheme > head_budget {
            break;
        }
        head.push_str(grapheme);
        head_width += width_of_grapheme;
    }

    let mut tail_parts = Vec::new();
    let mut tail_width = 0;
    for grapheme in graphemes.iter().rev() {
        let width_of_grapheme = UnicodeWidthStr::width(*grapheme);
        if tail_width + width_of_grapheme > tail_budget {
            break;
        }
        tail_parts.push(*grapheme);
        tail_width += width_of_grapheme;
    }
    tail_parts.reverse();
    format!("{}…{}", head, tail_parts.concat())
}

pub fn wrap_cells(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return vec![String::new()];
    }

    let mut lines = Vec::new();
    let mut line = String::new();
    let mut line_width = 0;
    for cluster in text.graphemes(true) {
        let cluster_width = cell_width(cluster);
        if line_width > 0 && line_width + cluster_width > width {
            lines.push(std::mem::take(&mut line));
            line_width = 0;
        }
        if cluster_width > width && line_width == 0 {
            lines.push(cluster.to_string());
            continue;
        }
        line.push_str(cluster);
        line_width += cluster_width;
    }
    if !line.is_empty() || lines.is_empty() {
        lines.push(line);
    }
    lines
}

pub fn sanitize_path_bytes(path: &std::path::Path) -> String {
    sanitize_bytes(path.as_os_str().as_encoded_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_sequences_and_invalid_utf8_are_visible_but_inert() {
        let input = b"before\x1b[2j\nline\ttab\xffafter";
        let original = input;

        let sanitized = sanitize_bytes(input);

        assert_eq!(sanitized, "before\\x1b[2j\\nline\\ttab�after");
        assert!(!sanitized.contains('\x1b'));
        assert!(!sanitized.contains('\n'));
        assert!(!sanitized.contains('\t'));
        assert_eq!(input, original);
    }

    #[test]
    fn japanese_combining_marks_and_emoji_use_cell_width() {
        assert_eq!(cell_width("日本語"), 6);
        assert_eq!(cell_width("e\u{301}"), 1);
        assert_eq!(cell_width("🙂"), 2);
    }

    #[test]
    fn truncation_preserves_grapheme_clusters() {
        assert_eq!(truncate_cells("日本語", 5), "日本…");
        assert_eq!(truncate_cells("e\u{301}abc", 3), "e\u{301}a…");
        assert_eq!(truncate_cells("🙂ab", 3), "🙂…");
        assert_eq!(truncate_cells("abc", 1), "…");
        assert_eq!(truncate_cells("abc", 0), "");
        assert_eq!(truncate_cells("ab", 2), "ab");
    }

    #[test]
    fn wrapping_preserves_full_text_at_grapheme_boundaries() {
        let wrapped = wrap_cells("ab日本e\u{301}🙂cd", 4);

        assert_eq!(wrapped.concat(), "ab日本e\u{301}🙂cd");
        assert!(wrapped.len() > 1);
        assert!(wrapped
            .iter()
            .all(|line| cell_width(line) <= 4 || line == "🙂"));
    }

    #[test]
    fn middle_truncation_preserves_the_distinguishing_tail() {
        let path = "/very/long/shared/prefix/project-a/node_modules";
        let truncated = truncate_cells_middle(path, 30);

        assert!(cell_width(&truncated) <= 30);
        assert!(truncated.contains('…'));
        assert!(truncated.ends_with("node_modules"));
        assert_eq!(truncate_cells_middle("🙂🙂🙂", 4), "🙂…");
        assert_eq!(truncate_cells_middle("abc", 1), "…");
    }

    #[test]
    fn extremely_narrow_wrapping_is_safe() {
        assert_eq!(wrap_cells("abc", 0), vec![String::new()]);
        assert_eq!(wrap_cells("abc", 1), vec!["a", "b", "c"]);
    }
}
