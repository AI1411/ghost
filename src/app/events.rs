use super::*;

impl AppController {
    pub fn handle_disk_event(&mut self, event: DiskWorkerEvent) -> Vec<AppAction> {
        let is_completion = matches!(event, DiskWorkerEvent::Completed { .. });
        let runtime_event = match event {
            DiskWorkerEvent::Progress {
                generation,
                target_count,
                measured_bytes,
            } => Some(RuntimeEvent::DiskProgress {
                generation,
                target_count,
                measured_bytes,
            }),
            DiskWorkerEvent::Artifact {
                generation,
                artifact,
            } => {
                if generation == self.runtime.disk_generation {
                    self.artifacts_in_generation.push(artifact);
                }
                None
            }
            DiskWorkerEvent::Volume { generation, usage } => {
                if generation == self.runtime.disk_generation {
                    self.volume = Some(usage);
                }
                None
            }
            DiskWorkerEvent::Completed {
                generation,
                completion,
            } => {
                if generation != self.runtime.disk_generation {
                    None
                } else {
                    let artifacts = std::mem::take(&mut self.artifacts_in_generation);
                    if !matches!(
                        &completion,
                        crate::disk_worker::DiskWorkerCompletion::Failure { .. }
                    ) {
                        for selection in &mut self.interaction.cleanup_selections {
                            if let Some(artifact) = artifacts
                                .iter()
                                .find(|artifact| artifact.path == selection.path)
                            {
                                selection.size_at_selection = artifact.size;
                                selection.protected |= artifact.cleanup_protected;
                                selection.latest_modified_at_selection =
                                    artifact.latest_modified.clone();
                            }
                        }
                    }
                    if matches!(
                        &completion,
                        crate::disk_worker::DiskWorkerCompletion::Success
                    ) {
                        if let Some(baseline) = &mut self.interaction.baseline {
                            std::sync::Arc::make_mut(baseline).verify_missing(&artifacts);
                        }
                        let present = artifacts
                            .iter()
                            .map(|artifact| artifact.path.as_path())
                            .collect::<std::collections::HashSet<_>>();
                        self.interaction
                            .cleanup_selections
                            .retain(|selection| present.contains(selection.path.as_path()));
                    }
                    let completion = match completion {
                        crate::disk_worker::DiskWorkerCompletion::Success => {
                            DiskCompletion::Success { artifacts }
                        }
                        crate::disk_worker::DiskWorkerCompletion::Partial { issues } => {
                            DiskCompletion::Partial { artifacts, issues }
                        }
                        crate::disk_worker::DiskWorkerCompletion::Failure { issues } => {
                            DiskCompletion::Failure { issues }
                        }
                    };
                    Some(RuntimeEvent::DiskCompleted {
                        generation,
                        completion,
                        observed_at: SystemTime::now(),
                    })
                }
            }
        };

        if let Some(event) = runtime_event {
            reduce(&mut self.runtime, event);
        }
        if is_completion && self.interaction.tab == AppTab::Storage {
            let keys = self.current_storage_keys();
            if let Some(selected) = self.interaction.selection_key.as_ref() {
                if let Some(index) = keys.iter().position(|key| key == selected) {
                    self.interaction.scroll = index;
                }
            }
        }
        vec![AppAction::Render(Box::new(self.snapshot()))]
    }

    pub fn handle_ports_result(
        &mut self,
        request_id: u64,
        outcome: PortsOutcome,
        observed_at: SystemTime,
    ) -> Vec<AppAction> {
        if request_id == self.runtime.ports_request {
            self.ports_scheduler.complete_scan();
            self.history
                .observe(&outcome, observed_at, &mut self.interaction.port_history);
        }
        if self.interaction.tab == AppTab::Ports {
            if let Some(selected_key) = self.interaction.selection_key.as_ref() {
                let next_listeners = match &outcome {
                    PortsOutcome::Success { listeners }
                    | PortsOutcome::Partial { listeners, .. } => Some(listeners),
                    PortsOutcome::Failure { .. } => None,
                };
                if let Some(next_listeners) = next_listeners {
                    if next_listeners
                        .iter()
                        .any(|listener| listener_key(listener) == *selected_key)
                    {
                        self.missing_listener = None;
                    } else if let Some(previous) = self
                        .runtime
                        .ports
                        .value()
                        .and_then(|listeners| {
                            listeners
                                .iter()
                                .find(|listener| listener_key(listener) == *selected_key)
                        })
                        .cloned()
                    {
                        self.missing_listener = Some(previous);
                    }
                }
            }
        }
        reduce(
            &mut self.runtime,
            RuntimeEvent::PortsCompleted {
                request_id,
                outcome,
                observed_at,
            },
        );
        if self.interaction.exact_port.is_some()
            && self.interaction.selection_key.is_none()
            && !self.interaction.search_editing
        {
            self.interaction.selection_key = self.current_port_keys().first().cloned();
        }
        vec![AppAction::Render(Box::new(self.snapshot()))]
    }

    pub fn handle_tick(&mut self, now_ms: u64) -> Vec<AppAction> {
        if self.quitting {
            return Vec::new();
        }
        if self.ports_scheduler.poll(now_ms).is_some() {
            return vec![AppAction::StartPortsScan {
                request_id: self.runtime.ports_request,
            }];
        }
        Vec::new()
    }
}
