use crate::disk_worker::{spawn_disk_worker, DiskWorkerEvent, DiskWorkerHandle, DiskWorkerPlan};

pub(crate) struct DiskScanSupervisor {
    active: Option<(u64, DiskWorkerHandle)>,
    pending_start: Option<u64>,
}

impl DiskScanSupervisor {
    pub(crate) fn new() -> Self {
        Self {
            active: None,
            pending_start: None,
        }
    }

    pub(crate) fn start(&mut self, generation: u64, plan: &DiskWorkerPlan) {
        if self.active.is_some() {
            self.cancel_active();
            self.pending_start = Some(generation);
        } else {
            self.spawn(generation, plan);
        }
    }

    pub(crate) fn cancel(&mut self, generation: u64) {
        if self
            .active
            .as_ref()
            .is_some_and(|(active, _)| *active == generation)
        {
            self.cancel_active();
        }
    }

    pub(crate) fn cancel_active(&mut self) {
        if let Some((_, worker)) = &self.active {
            worker.cancel();
        }
    }

    pub(crate) fn reap_finished(&mut self, plan: &DiskWorkerPlan) -> Vec<DiskWorkerEvent> {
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

    pub(crate) fn active_worker(&self) -> Option<&DiskWorkerHandle> {
        self.active.as_ref().map(|(_, worker)| worker)
    }

    fn spawn(&mut self, generation: u64, plan: &DiskWorkerPlan) {
        self.active = Some((generation, spawn_disk_worker(generation, plan.clone(), 64)));
    }
}

#[cfg(test)]
mod tests {
    use crate::{cache::CachePlatform, disk_worker::DiskWorkerEvent};

    use super::*;

    #[test]
    fn reaping_a_finished_disk_worker_returns_its_completion_event() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().canonicalize().expect("canonical tempdir");
        let plan = DiskWorkerPlan {
            protected: Default::default(),
            excludes: Default::default(),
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

        assert!(events
            .iter()
            .any(|event| matches!(event, DiskWorkerEvent::Completed { generation: 7, .. })));
        assert!(supervisor.active_worker().is_none());
    }
}
