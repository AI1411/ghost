use std::{
    io,
    path::PathBuf,
    sync::mpsc::{channel, Sender},
    time::{Instant, SystemTime},
};

use crossterm::event::{self, Event, KeyEventKind};
use ratatui::{backend::CrosstermBackend, Terminal};

use crate::{
    app::{AppAction, AppController, AppInput},
    cache::CachePlatform,
    cli::ScanRequest,
    disk_supervisor::DiskScanSupervisor,
    disk_worker::DiskWorkerPlan,
    domain::{IssueCause, IssueDetail, IssueSource, IssueSubject},
    keymap::map_input,
    platform::system_mount_table,
    port_supervisor::PortScanSupervisor,
    ports_poll::PortsOutcome,
    scope::{resolve_scope, RejectedRoot, RootRejectionReason},
    terminal::{CrosstermTerminalOps, TerminalGuard},
    ui::render_app,
};

pub fn run_app(request: ScanRequest) -> io::Result<()> {
    run_with_port(request, None)
}

pub(crate) fn scan_plan(request: ScanRequest) -> io::Result<DiskWorkerPlan> {
    let cwd = std::env::current_dir()?;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| cwd.clone());
    let scope = resolve_scope(&request, &cwd, &home);
    let mount_table = system_mount_table().ok().map(|report| report.table);
    let initial_issues = scope.rejected.iter().map(scope_issue).collect();
    let plan = DiskWorkerPlan {
        excludes: crate::scope::PathSet::new(&request.excludes, &cwd),
        protected: crate::scope::PathSet::new(&request.protected, &cwd),
        roots: scope.roots,
        home,
        trash_paths: default_trash_paths(),
        cache_platform: CachePlatform::current(),
        mount_table,
        initial_issues,
    };
    Ok(plan)
}

pub fn run_with_port(request: ScanRequest, port: Option<u16>) -> io::Result<()> {
    let plan = scan_plan(request)?;
    let _guard = TerminalGuard::acquire(CrosstermTerminalOps::new())?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend)?;
    let mut app = AppController::new();
    if let Some(port) = port {
        app.open_port(port);
    }
    app.set_scan_roots(plan.roots.clone());
    app.set_mount_table(plan.mount_table.clone());
    app.set_volume_path(plan.home.clone());
    let mut disk_worker = DiskScanSupervisor::new();
    let (ports_tx, ports_rx) = channel();
    let mut ports = PortScanSupervisor::new(plan.mount_table.clone());
    let started = Instant::now();
    let mut stop = false;

    execute_actions(
        app.startup(),
        &mut terminal,
        &mut disk_worker,
        &plan,
        &mut ports,
        &ports_tx,
        &mut stop,
    )?;

    while !stop {
        let mut input_actions = Vec::new();
        let mut wait = std::time::Duration::from_millis(25);
        while event::poll(wait)? {
            wait = std::time::Duration::ZERO;
            match event::read()? {
                Event::Key(key) => {
                    if key.kind != KeyEventKind::Release {
                        input_actions.extend(app.handle_input(
                            map_input(
                                key.code,
                                key.modifiers,
                                app.is_search_editing(),
                                app.is_filter_modal(),
                                app.is_overlay_open(),
                            ),
                            started.elapsed().as_millis() as u64,
                            usize::from(terminal.size()?.height),
                            usize::from(terminal.size()?.width),
                        ));
                    }
                }
                Event::Resize(_, _) => {
                    input_actions.extend(app.handle_input(
                        AppInput::Resize,
                        started.elapsed().as_millis() as u64,
                        usize::from(terminal.size()?.height),
                        usize::from(terminal.size()?.width),
                    ));
                }
                _ => {}
            }
        }
        execute_actions(
            input_actions,
            &mut terminal,
            &mut disk_worker,
            &plan,
            &mut ports,
            &ports_tx,
            &mut stop,
        )?;

        let mut events = Vec::new();
        if let Some(worker) = disk_worker.active_worker() {
            while let Some(event) = worker.queue.try_pop() {
                events.push(event);
            }
        }
        events.extend(disk_worker.reap_finished(&plan));
        if !events.is_empty() {
            let mut latest_render = None;
            for event in events {
                for action in app.handle_disk_event(event) {
                    match action {
                        AppAction::Render(snapshot) => latest_render = Some(snapshot),
                        action => execute_actions(
                            vec![action],
                            &mut terminal,
                            &mut disk_worker,
                            &plan,
                            &mut ports,
                            &ports_tx,
                            &mut stop,
                        )?,
                    }
                }
            }
            if let Some(snapshot) = latest_render {
                execute_actions(
                    vec![AppAction::Render(snapshot)],
                    &mut terminal,
                    &mut disk_worker,
                    &plan,
                    &mut ports,
                    &ports_tx,
                    &mut stop,
                )?;
            }
        }

        while let Ok((request_id, outcome, observed_at)) = ports_rx.try_recv() {
            ports.finished(request_id, &ports_tx);
            execute_actions(
                app.handle_ports_result(request_id, outcome, observed_at),
                &mut terminal,
                &mut disk_worker,
                &plan,
                &mut ports,
                &ports_tx,
                &mut stop,
            )?;
        }

        execute_actions(
            app.handle_tick(started.elapsed().as_millis() as u64),
            &mut terminal,
            &mut disk_worker,
            &plan,
            &mut ports,
            &ports_tx,
            &mut stop,
        )?;
    }

    disk_worker.cancel_active();
    Ok(())
}

fn scope_issue(rejected: &RejectedRoot) -> IssueDetail {
    IssueDetail {
        source: IssueSource::Scope,
        operation: "resolve scan root".to_string(),
        subject: IssueSubject::Path(rejected.resolved.clone()),
        cause: match &rejected.reason {
            RootRejectionReason::Missing => IssueCause::NotFound,
            RootRejectionReason::Empty
            | RootRejectionReason::NotDirectory
            | RootRejectionReason::ContainsLink => IssueCause::InvalidData,
            RootRejectionReason::Inaccessible(kind)
                if *kind == std::io::ErrorKind::PermissionDenied =>
            {
                IssueCause::PermissionDenied
            }
            RootRejectionReason::Inaccessible(kind) => {
                IssueCause::Other(format!("inaccessible path: {kind:?}"))
            }
        },
        impact: "this scan root was not scanned".to_string(),
    }
}

fn default_trash_paths() -> Vec<PathBuf> {
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        vec![home.join(".Trash"), home.join(".local/share/Trash")]
    } else {
        Vec::new()
    }
}

fn execute_actions(
    actions: Vec<AppAction>,
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    disk_worker: &mut DiskScanSupervisor,
    plan: &DiskWorkerPlan,
    ports: &mut PortScanSupervisor,
    ports_tx: &Sender<(u64, PortsOutcome, SystemTime)>,
    stop: &mut bool,
) -> io::Result<()> {
    for action in actions {
        match action {
            AppAction::Render(snapshot) => {
                terminal.draw(|frame| render_app(frame, &snapshot))?;
            }
            AppAction::StartDiskScan { generation } => disk_worker.start(generation, plan),
            AppAction::CancelDiskScan { generation } => disk_worker.cancel(generation),
            AppAction::StartPortsScan { request_id } => ports.start(request_id, ports_tx),
            AppAction::CancelPortsScan { request_id } => ports.cancel(request_id),
            AppAction::Stop => *stop = true,
        }
    }
    Ok(())
}
