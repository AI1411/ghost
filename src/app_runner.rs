use std::{
    io,
    path::PathBuf,
    sync::mpsc::{channel, Sender},
    time::{Instant, SystemTime},
};

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::{backend::CrosstermBackend, Terminal};

use crate::{
    app::{AppAction, AppController, AppInput},
    cache::CachePlatform,
    cli::ScanRequest,
    disk_worker::{spawn_disk_worker, DiskWorkerHandle, DiskWorkerPlan},
    domain::{IssueCause, IssueDetail, IssueSource, IssueSubject},
    platform::system_mount_table,
    ports_poll::PortsOutcome,
    ports_scan::scan_ports_once,
    scope::{resolve_scope, RejectedRoot, RootRejectionReason},
    terminal::{CrosstermTerminalOps, TerminalGuard},
    ui::render_app,
};

pub fn run_app(request: ScanRequest) -> io::Result<()> {
    let cwd = std::env::current_dir()?;
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| cwd.clone());
    let scope = resolve_scope(&request, &cwd, &home);
    let mount_table = system_mount_table().ok().map(|report| report.table);
    let initial_issues = scope.rejected.iter().map(scope_issue).collect();
    let plan = DiskWorkerPlan {
        roots: scope.roots,
        home,
        trash_paths: default_trash_paths(),
        cache_platform: CachePlatform::current(),
        mount_table,
        initial_issues,
    };

    let _guard = TerminalGuard::acquire(CrosstermTerminalOps::new())?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend)?;
    let mut app = AppController::new();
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

fn map_input(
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
            KeyCode::Char('1') => AppInput::OpenTab(crate::app::AppTab::Overview),
            KeyCode::Char('2') => AppInput::OpenTab(crate::app::AppTab::Storage),
            KeyCode::Char('3') => AppInput::OpenTab(crate::app::AppTab::Ports),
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
        KeyCode::Char('f') => AppInput::ToggleFilterMode,
        KeyCode::Char('s') => AppInput::CycleSort,
        KeyCode::Char(' ') => AppInput::ToggleCleanupSelection,
        KeyCode::Char('i') => AppInput::ShowDiagnostics,
        KeyCode::Char('?') => AppInput::ShowHelp,
        KeyCode::Char('1') => AppInput::OpenTab(crate::app::AppTab::Overview),
        KeyCode::Char('2') => AppInput::OpenTab(crate::app::AppTab::Storage),
        KeyCode::Char('3') => AppInput::OpenTab(crate::app::AppTab::Ports),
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

struct DiskScanSupervisor {
    active: Option<(u64, DiskWorkerHandle)>,
    pending_start: Option<u64>,
}

impl DiskScanSupervisor {
    fn new() -> Self {
        Self {
            active: None,
            pending_start: None,
        }
    }

    fn start(&mut self, generation: u64, plan: &DiskWorkerPlan) {
        if self.active.is_some() {
            self.cancel_active();
            self.pending_start = Some(generation);
        } else {
            self.spawn(generation, plan);
        }
    }

    fn cancel(&mut self, generation: u64) {
        if self
            .active
            .as_ref()
            .is_some_and(|(active, _)| *active == generation)
        {
            self.cancel_active();
        }
    }

    fn cancel_active(&mut self) {
        if let Some((_, worker)) = &self.active {
            worker.cancel();
        }
    }

    fn reap_finished(&mut self, plan: &DiskWorkerPlan) -> Vec<crate::disk_worker::DiskWorkerEvent> {
        if !self
            .active
            .as_ref()
            .is_some_and(|(_, worker)| worker.is_finished())
        {
            return Vec::new();
        }
        let Some((_, worker)) = self.active.take() else {
            return Vec::new();
        };
        let mut events = Vec::new();
        while let Some(event) = worker.queue.try_pop() {
            events.push(event);
        }
        worker.join();
        if let Some(generation) = self.pending_start.take() {
            self.spawn(generation, plan);
        }
        events
    }

    fn active_worker(&self) -> Option<&DiskWorkerHandle> {
        self.active.as_ref().map(|(_, worker)| worker)
    }

    fn spawn(&mut self, generation: u64, plan: &DiskWorkerPlan) {
        self.active = Some((generation, spawn_disk_worker(generation, plan.clone(), 64)));
    }
}

struct PortScanSupervisor {
    running: Option<u64>,
    pending: Option<u64>,
    mount_table: Option<crate::platform::MountTable>,
}

impl PortScanSupervisor {
    fn new(mount_table: Option<crate::platform::MountTable>) -> Self {
        Self {
            running: None,
            pending: None,
            mount_table,
        }
    }

    fn start(&mut self, request_id: u64, tx: &Sender<(u64, PortsOutcome, SystemTime)>) {
        if self.running.is_some() {
            self.pending = Some(request_id);
            return;
        }
        self.spawn(request_id, tx);
    }

    fn cancel(&mut self, request_id: u64) {
        if self.pending == Some(request_id) {
            self.pending = None;
        }
    }

    fn finished(&mut self, request_id: u64, tx: &Sender<(u64, PortsOutcome, SystemTime)>) {
        if self.running == Some(request_id) {
            self.running = None;
        }
        if let Some(next) = self.pending.take() {
            self.spawn(next, tx);
        }
    }

    fn spawn(&mut self, request_id: u64, tx: &Sender<(u64, PortsOutcome, SystemTime)>) {
        self.running = Some(request_id);
        let tx = tx.clone();
        let mount_table = self.mount_table.clone();
        std::thread::spawn(move || {
            let outcome = scan_ports_once(request_id, mount_table.as_ref());
            let _ = tx.send((request_id, outcome, SystemTime::now()));
        });
    }
}

#[cfg(test)]
mod tests {
    use crossterm::event::KeyModifiers;

    use super::*;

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

    #[test]
    fn reaping_a_finished_disk_worker_returns_its_completion_event() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().canonicalize().expect("canonical tempdir");
        let plan = DiskWorkerPlan {
            roots: vec![crate::scope::ScanRoot {
                path: root.clone(),
                explicit: true,
            }],
            home: root,
            trash_paths: Vec::new(),
            cache_platform: CachePlatform::current(),
            mount_table: None,
            initial_issues: Vec::new(),
        };
        let mut supervisor = DiskScanSupervisor::new();
        supervisor.spawn(7, &plan);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !supervisor
            .active_worker()
            .is_some_and(DiskWorkerHandle::is_finished)
        {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let events = supervisor.reap_finished(&plan);

        assert!(events.iter().any(|event| matches!(
            event,
            crate::disk_worker::DiskWorkerEvent::Completed { generation: 7, .. }
        )));
        assert!(supervisor.active_worker().is_none());
    }
}
