use ratatui::{widgets::Clear, Frame};

pub fn clear(frame: &mut Frame<'_>) {
    frame.render_widget(Clear, frame.area());
}

use ratatui::{
    text::Line,
    widgets::{Paragraph, Wrap},
};

use crate::{
    app::RenderSnapshot,
    domain::{ByteCount, Observation},
    runtime::DiskScanStatus,
    summary::format_byte_count,
};

pub fn render_app(frame: &mut Frame<'_>, snapshot: &RenderSnapshot) {
    clear(frame);
    let disk = match &snapshot.disk {
        DiskScanStatus::NotStarted => "disk: not started".to_string(),
        DiskScanStatus::InProgress => format!(
            "disk: scanning {} targets, {}",
            snapshot.disk_target_count,
            format_byte_count(snapshot.measured_bytes)
        ),
        DiskScanStatus::Success { artifacts, .. } => format!("disk: {} artifacts", artifacts.len()),
        DiskScanStatus::Partial {
            artifacts, issues, ..
        } => {
            format!(
                "disk: {} artifacts, {} issues",
                artifacts.len(),
                issues.len()
            )
        }
        DiskScanStatus::Failure { issues, .. } => format!("disk: failed ({} issues)", issues.len()),
    };
    let volume = snapshot.volume.as_ref().map(|usage| {
        format!(
            "volume: {} used / {} total, {} available",
            format_byte_count(usage.used),
            format_byte_count(usage.total),
            format_byte_count(usage.available)
        )
    });
    let ports = match &snapshot.ports {
        Observation::NotStarted => "ports: not started".to_string(),
        Observation::InProgress => "ports: scanning".to_string(),
        Observation::Success { value, .. } => format!("ports: {} listeners", value.len()),
        Observation::Partial { value, issues, .. } => {
            format!("ports: {} listeners, {} issues", value.len(), issues.len())
        }
        Observation::Failure { .. } => "ports: unavailable".to_string(),
        Observation::Stale { value, .. } => format!("ports: {} listeners (stale)", value.len()),
    };
    let mut lines = vec![
        Line::from(format!(
            "ghost - {:?} - search: {}",
            snapshot.interaction.tab, snapshot.interaction.search
        )),
        Line::from(disk),
        Line::from(volume.unwrap_or_else(|| "volume: unknown".to_string())),
        Line::from(ports),
        Line::from(""),
    ];
    lines.extend(snapshot.artifacts.iter().take(20).map(|item| {
        let mut labels = Vec::new();
        if item.live {
            labels.push("LIVE");
        }
        if item.signals.old.is_some() {
            labels.push("OLD");
        }
        if item.signals.large.is_some() {
            labels.push("LARGE");
        }
        if item.size_partial || item.time_partial {
            labels.push("PARTIAL");
        }
        let size = match item.artifact.size {
            ByteCount::Unknown => "?".to_string(),
            count => format_byte_count(count),
        };
        Line::from(format!(
            "{} {:10} {}",
            item.artifact.path.display(),
            size,
            labels.join(" ")
        ))
    }));
    frame.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: false }),
        frame.area(),
    );
}
