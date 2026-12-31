use super::*;

pub(super) fn list_start(
    scroll: usize,
    selected: Option<usize>,
    len: usize,
    capacity: usize,
) -> usize {
    let start = match selected {
        Some(index) => scroll.clamp((index + 1).saturating_sub(capacity), index),
        None => scroll,
    };
    start.min(len.saturating_sub(capacity))
}

pub(super) fn absolute_time(time: SystemTime) -> String {
    let datetime: DateTime<Utc> = time.into();
    datetime.format("%Y-%m-%d %H:%M:%S UTC").to_string()
}

pub(super) fn format_elapsed(seconds: u64) -> String {
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3_600 {
        format!("{}m", seconds / 60)
    } else if seconds < 86_400 {
        format!("{}h", seconds / 3_600)
    } else {
        format!("{}d", seconds / 86_400)
    }
}

pub(super) fn no_matches(snapshot: &RenderSnapshot, total: usize) -> String {
    let hint = if snapshot.interaction.search_editing || snapshot.interaction.filter_modal {
        "Enter finish editing"
    } else {
        "Shift+R reset filters"
    };
    format!("0 of {total} · no matches · {hint}")
}
