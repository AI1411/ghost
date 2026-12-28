use std::{sync::mpsc::Sender, time::SystemTime};

use crate::{platform::MountTable, ports_poll::PortsOutcome, ports_scan::scan_ports_once};

pub(crate) struct PortScanSupervisor {
    running: Option<u64>,
    pending: Option<u64>,
    mount_table: Option<MountTable>,
}

impl PortScanSupervisor {
    pub(crate) fn new(mount_table: Option<MountTable>) -> Self {
        Self {
            running: None,
            pending: None,
            mount_table,
        }
    }

    pub(crate) fn start(&mut self, request_id: u64, tx: &Sender<(u64, PortsOutcome, SystemTime)>) {
        if self.running.is_some() {
            self.pending = Some(request_id);
            return;
        }
        self.spawn(request_id, tx);
    }

    pub(crate) fn cancel(&mut self, request_id: u64) {
        if self.pending == Some(request_id) {
            self.pending = None;
        }
    }

    pub(crate) fn finished(
        &mut self,
        request_id: u64,
        tx: &Sender<(u64, PortsOutcome, SystemTime)>,
    ) {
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
