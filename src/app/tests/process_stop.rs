use super::*;

fn stoppable_listener() -> (std::net::TcpListener, Listener) {
    let socket = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let mut item = listener(socket.local_addr().unwrap().port(), None);
    item.key.pid = std::process::id();
    item.key.start_token = "stable-test-start".to_string();
    item.owner_uid = Some(unsafe { libc::geteuid() });
    item.process_name = Some("ghost-test".to_string());
    item.working_directory =
        Measurement::complete(std::env::current_dir().unwrap().canonicalize().unwrap());
    item.started_at = Measurement::complete(SystemTime::now());
    (socket, item)
}

fn fake_process_stop_executor(
    target: &ProcessStopTarget,
    _mount_table: Option<&MountTable>,
    executed_at: SystemTime,
) -> ProcessStopExecutionReport {
    ProcessStopExecutionReport {
        target: target.clone(),
        executed_at,
        status: crate::process_stop::ProcessStopExecutionStatus::Signaled,
        post_state: crate::process_stop::ProcessPostState::Exited,
    }
}

fn process_stop_app(listener: Listener) -> AppController {
    let mut app = AppController::new();
    app.startup();
    app.set_observed_at(T0);
    app.set_process_stop_executor(fake_process_stop_executor);
    app.handle_ports_result(
        1,
        PortsOutcome::Success {
            listeners: vec![listener.clone()],
        },
        T0,
    );
    app.interaction.tab = AppTab::Ports;
    app.interaction.selection_key = Some(listener_key(&listener));
    app
}

#[test]
fn process_stop_review_starts_on_cancel_and_cancel_executes_nothing() {
    let (_socket, item) = stoppable_listener();
    let mut app = process_stop_app(item);

    app.handle_input(AppInput::OpenProcessStopReview, 0, 24, 80);
    let review = app.interaction.process_stop_review.as_ref().unwrap();
    assert_eq!(review.focus, ProcessStopReviewFocus::Cancel);
    assert!(matches!(review.phase, ProcessStopReviewPhase::Confirmation));
    let lines = crate::ui::process_stop_review_text_lines(&app.snapshot(), 80).join("\n");
    assert!(lines.contains("Cancel"));
    assert!(lines.contains("SIGTERM is requested once"));

    app.handle_input(AppInput::Enter, 0, 24, 80);

    assert!(app.interaction.process_stop_review.is_none());
}

#[test]
fn process_stop_confirmation_executes_once_and_shows_result_before_closing() {
    let (_socket, item) = stoppable_listener();
    let mut app = process_stop_app(item);

    app.handle_input(AppInput::OpenProcessStopReview, 0, 24, 80);
    app.handle_input(AppInput::MoveRight, 0, 24, 80);
    app.handle_input(AppInput::Enter, 0, 24, 80);

    let review = app.interaction.process_stop_review.as_ref().unwrap();
    assert!(matches!(review.phase, ProcessStopReviewPhase::Result(_)));
    let lines = crate::ui::process_stop_review_text_lines(&app.snapshot(), 80).join("\n");
    assert!(lines.contains("SIGTERM was requested once"));
    assert!(lines.contains("Current state: process exited"));
    assert!(lines.contains("No additional stop was attempted"));

    app.handle_input(AppInput::Enter, 0, 24, 80);
    assert!(app.interaction.process_stop_review.is_none());
}

#[test]
fn process_stop_unavailable_identity_never_executes() {
    let (_socket, mut item) = stoppable_listener();
    item.started_at = Measurement::unknown();
    let mut app = process_stop_app(item);

    app.handle_input(AppInput::OpenProcessStopReview, 0, 24, 80);
    let review = app.interaction.process_stop_review.as_ref().unwrap();
    assert!(matches!(
        review.phase,
        ProcessStopReviewPhase::Unavailable(_)
    ));
    let lines = crate::ui::process_stop_review_text_lines(&app.snapshot(), 80).join("\n");
    assert!(lines.contains("No process was signaled"));

    app.handle_input(AppInput::Enter, 0, 24, 80);
    assert!(app.interaction.process_stop_review.is_none());
}

#[test]
fn process_stop_uses_the_open_detail_instead_of_a_changed_search_selection() {
    let (_detail_socket, detailed) = stoppable_listener();
    let mut searched = detailed.clone();
    searched.key.port = detailed.key.port.wrapping_add(1);
    searched.key.start_token = format!("{}-searched", detailed.key.start_token);
    let mut app = process_stop_app(detailed.clone());
    app.handle_ports_result(
        1,
        PortsOutcome::Success {
            listeners: vec![detailed.clone(), searched.clone()],
        },
        T0,
    );
    app.interaction.detail_key = Some(listener_key(&detailed));
    app.interaction.selection_key = Some(listener_key(&searched));

    app.handle_input(AppInput::OpenProcessStopReview, 0, 24, 80);

    let review = app.interaction.process_stop_review.as_ref().unwrap();
    assert_eq!(
        review.target.as_ref().map(|target| &target.endpoint),
        Some(&detailed.key)
    );
}
