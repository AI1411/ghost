use super::*;

fn port_detail_view_lines(snapshot: &RenderSnapshot, width: usize, height: usize) -> Vec<String> {
    let key = snapshot.interaction.detail_key.as_ref();
    let listener = key.and_then(|key| {
        snapshot.ports.value().and_then(|listeners| {
            listeners
                .iter()
                .find(|listener| listener_key(listener) == *key)
                .or(snapshot
                    .missing_listener
                    .as_ref()
                    .filter(|listener| listener_key(listener) == *key))
        })
    });
    let mut detail = listener
        .map(|listener| port_detail_lines(listener, &snapshot.artifacts, width))
        .unwrap_or_else(|| {
            vec![
                "PORT DETAIL".to_string(),
                "The selected listener is no longer present.".to_string(),
            ]
        });
    if listener.is_some_and(|listener| {
        snapshot
            .missing_listener
            .as_ref()
            .is_some_and(|missing| listener_key(missing) == listener_key(listener))
    }) {
        detail.insert(1, "No longer listening".to_string());
    }
    let capacity = detail_capacity(height);
    let max_scroll = detail.len().saturating_sub(capacity);
    let scroll = snapshot.interaction.detail_scroll.min(max_scroll);
    let mut lines = detail
        .iter()
        .skip(scroll)
        .take(capacity)
        .cloned()
        .collect::<Vec<_>>();
    let remaining = detail.len().saturating_sub(scroll + capacity);
    if remaining > 0 {
        lines.push(format!("... {remaining} more lines (Down) - Esc back"));
    } else {
        lines.push("Esc back".to_string());
    }
    lines
}

pub(super) fn ports_text_lines(
    snapshot: &RenderSnapshot,
    width: usize,
    height: usize,
) -> Vec<String> {
    if snapshot.interaction.detail_key.is_some() {
        return port_detail_view_lines(snapshot, width, height);
    }
    let Some(listeners) = snapshot.ports.value() else {
        let message = match &snapshot.ports {
            Observation::NotStarted => "Listener scan not started",
            Observation::InProgress => "Scanning listeners…",
            _ => "Listener scan failed · i diagnostics",
        };
        return vec!["PORTS".to_string(), message.into()];
    };
    let mut rows = listeners
        .iter()
        .filter(|listener| {
            snapshot
                .interaction
                .port_key_filter
                .as_ref()
                .is_none_or(|filter| filter.contains(&listener_key(listener)))
                && listener_matches_search(listener, snapshot.interaction.active_search())
        })
        .cloned()
        .collect::<Vec<_>>();
    sort_listeners(&mut rows, snapshot.interaction.port_sort);
    let endpoint_count = rows.len();
    let process_count = rows
        .iter()
        .map(|listener| (listener.key.pid, listener.key.start_token.clone()))
        .collect::<HashSet<_>>()
        .len();
    let detached_count = rows
        .iter()
        .filter(|listener| listener.has_controlling_terminal == Some(false))
        .count();
    let stale = if matches!(snapshot.ports, Observation::Stale { .. }) {
        " · stale"
    } else {
        ""
    };
    let mut lines = vec![
        "PORTS  /  TCP listeners".to_string(),
        format!(
            "{endpoint_count} endpoints · {process_count} processes · {detached_count} detached{stale}"
        ),
        format!(
            "sort: {} - s sort",
            match snapshot.interaction.port_sort {
                crate::app::PortSort::PortAscending => "port asc",
                crate::app::PortSort::UptimeDescending => "uptime desc",
                crate::app::PortSort::PidAscending => "pid asc",
            }
        ),
        "BIND ADDRESS         PROCESS       PID  UPTIME TTY   SIGNAL".to_string(),
    ];

    if rows.is_empty() {
        if !matches!(snapshot.ports, Observation::Success { .. }) {
            lines.push("Listener data incomplete · i diagnostics".into());
        }
        if !listeners.is_empty() {
            if snapshot.interaction.port_key_filter.is_some() {
                lines.push("Related listeners only".into());
            }
            lines.push(shared::no_matches(snapshot, listeners.len()));
        } else if matches!(snapshot.ports, Observation::Success { .. }) {
            lines.push("no listeners".into());
        }
    }
    if let Some(missing) = &snapshot.missing_listener {
        rows.push(missing.clone());
    }
    if rows.is_empty() {
        return lines;
    }

    let capacity = ports_list_capacity(height);
    let selected_key = snapshot
        .interaction
        .selection_key
        .clone()
        .or_else(|| rows.first().map(listener_key));
    let selected_index = selected_key.as_ref().and_then(|key| {
        rows.iter()
            .position(|listener| listener_key(listener) == *key)
    });
    let scroll = shared::list_start(
        snapshot.interaction.scroll,
        selected_index,
        rows.len(),
        capacity,
    );
    for listener in rows.iter().skip(scroll).take(capacity) {
        let key = listener_key(listener);
        let missing = snapshot
            .missing_listener
            .as_ref()
            .is_some_and(|missing| listener_key(missing) == key);
        lines.push(listener_row(
            listener,
            selected_key.as_deref() == Some(key.as_str()),
            missing,
            width,
        ));
    }
    let remaining = rows.len().saturating_sub(scroll + capacity);
    if remaining > 0 {
        lines.push(format!("... {remaining} more (PageDown)"));
    }
    if let Some(key) = selected_key {
        if let Some(listener) = rows.iter().find(|listener| listener_key(listener) == key) {
            if snapshot
                .missing_listener
                .as_ref()
                .is_some_and(|missing| listener_key(missing) == key)
            {
                lines.push("selected: No longer listening".to_string());
            } else if let Some(working_directory) = listener.working_directory.value.as_ref() {
                lines.push(format!(
                    "working dir {}",
                    truncate_cells_middle(
                        &sanitize_path_bytes(working_directory),
                        width.saturating_sub(13).max(1)
                    )
                ));
            }
        }
    }
    lines
}

pub(super) fn listener_row(
    listener: &crate::domain::Listener,
    selected: bool,
    missing: bool,
    width: usize,
) -> String {
    let marker = if selected { "›" } else { " " };
    let endpoint = endpoint_display(listener);
    let process = listener
        .process_name
        .as_deref()
        .map(sanitize_text)
        .unwrap_or_else(|| "?".to_string());
    let uptime = listener
        .started_at
        .value
        .map(|started| {
            let elapsed = SystemTime::now()
                .duration_since(started)
                .map(|duration| duration.as_secs())
                .unwrap_or(0);
            format_elapsed(elapsed)
        })
        .unwrap_or_else(|| "--".to_string());
    let tty = match listener.has_controlling_terminal {
        Some(true) => "tty",
        Some(false) => "none",
        None => "?",
    };
    let signal = if missing {
        "No longer listening"
    } else if listener.has_controlling_terminal == Some(false) {
        "DETACHED"
    } else {
        "—"
    };
    if width < 80 {
        let endpoint_width = width.saturating_sub(32).max(10);
        let endpoint = truncate_cells_middle(&endpoint, endpoint_width);
        let process = truncate_cells(&process, 10);
        return truncate_cells(
            &format!(
                "{marker} {endpoint} {process:<10} {:>5} {signal}",
                listener.key.pid
            ),
            width,
        );
    }
    if width < 104 {
        return truncate_cells(
            &format!(
                "{marker}{endpoint:<21} {process:<12} {:>5} {:>6} {signal}",
                listener.key.pid, uptime
            ),
            width,
        );
    }
    truncate_cells(
        &format!(
            "{marker}{endpoint:<21} {process:<12} {:>5} {:>6} {:<5} {signal}",
            listener.key.pid, uptime, tty
        ),
        width,
    )
}

fn endpoint_display(listener: &crate::domain::Listener) -> String {
    let key = &listener.key;
    if key.address.is_unspecified() {
        return format!("*:{}", key.port);
    }
    if key.address.is_ipv6() {
        format!("[{}]:{}", key.address, key.port)
    } else {
        format!("{}:{}", key.address, key.port)
    }
}
