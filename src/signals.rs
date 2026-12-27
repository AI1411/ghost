use std::time::SystemTime;

use crate::domain::{Artifact, ByteCount, Completeness, Listener, Measurement};

pub const OLD_THRESHOLD_SECONDS: u64 = 60 * 86_400;
pub const LARGE_THRESHOLD_BYTES: u64 = 1_073_741_824;
pub const DETACHED_THRESHOLD_SECONDS: u64 = 86_400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OldEvidence {
    pub latest_modified: SystemTime,
    pub observed_at: SystemTime,
    pub age_seconds: u64,
    pub threshold_seconds: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LargeEvidence {
    pub bytes: u64,
    pub lower_bound_only: bool,
    pub threshold_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetachedEvidence {
    pub started_at: SystemTime,
    pub observed_at: SystemTime,
    pub uptime_seconds: u64,
    pub threshold_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ArtifactSignals {
    pub old: Option<OldEvidence>,
    pub large: Option<LargeEvidence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ListenerSignals {
    pub detached: Option<DetachedEvidence>,
}

fn complete_time(measurement: &Measurement<SystemTime>) -> Option<SystemTime> {
    match measurement.completeness {
        Completeness::Complete => measurement.value,
        Completeness::Partial => None,
    }
}

fn elapsed_seconds(start: SystemTime, observed_at: SystemTime) -> Option<u64> {
    observed_at
        .duration_since(start)
        .ok()
        .map(|duration| duration.as_secs())
}

pub fn evaluate_artifact_signals(artifact: &Artifact, observed_at: SystemTime) -> ArtifactSignals {
    let old = complete_time(&artifact.latest_modified).and_then(|latest_modified| {
        let age_seconds = elapsed_seconds(latest_modified, observed_at)?;
        (age_seconds >= OLD_THRESHOLD_SECONDS).then_some(OldEvidence {
            latest_modified,
            observed_at,
            age_seconds,
            threshold_seconds: OLD_THRESHOLD_SECONDS,
        })
    });

    let large = match artifact.size {
        ByteCount::Exact(bytes) if bytes >= LARGE_THRESHOLD_BYTES => Some(LargeEvidence {
            bytes,
            lower_bound_only: false,
            threshold_bytes: LARGE_THRESHOLD_BYTES,
        }),
        ByteCount::AtLeast(bytes) if bytes >= LARGE_THRESHOLD_BYTES => Some(LargeEvidence {
            bytes,
            lower_bound_only: true,
            threshold_bytes: LARGE_THRESHOLD_BYTES,
        }),
        _ => None,
    };

    ArtifactSignals { old, large }
}

pub fn evaluate_listener_signals(listener: &Listener, observed_at: SystemTime) -> ListenerSignals {
    let detached = if listener.has_controlling_terminal == Some(false) {
        complete_time(&listener.started_at).and_then(|started_at| {
            let uptime_seconds = elapsed_seconds(started_at, observed_at)?;
            (uptime_seconds >= DETACHED_THRESHOLD_SECONDS).then_some(DetachedEvidence {
                started_at,
                observed_at,
                uptime_seconds,
                threshold_seconds: DETACHED_THRESHOLD_SECONDS,
            })
        })
    } else {
        None
    };

    ListenerSignals { detached }
}

#[cfg(test)]
mod tests {
    use std::{
        net::IpAddr,
        path::PathBuf,
        time::{Duration, UNIX_EPOCH},
    };

    use crate::domain::{AddressFamily, ArtifactKind, DetectionReason, EndpointKey};

    use super::*;

    const NOW: SystemTime = UNIX_EPOCH;

    fn artifact(latest_modified: Measurement<SystemTime>, size: ByteCount) -> Artifact {
        Artifact {
            path: PathBuf::from("/repo/app/node_modules"),
            kind: ArtifactKind::Dependencies,
            detection_reason: DetectionReason::NodeModulesWithPackageJson,
            size,
            latest_modified,
            shared_files: false,
            project_boundary: None,
        }
    }

    fn complete_time_at(seconds_before_now: u64) -> Measurement<SystemTime> {
        Measurement {
            value: Some(NOW - Duration::from_secs(seconds_before_now)),
            completeness: Completeness::Complete,
        }
    }

    fn listener(
        started_at: Measurement<SystemTime>,
        has_controlling_terminal: Option<bool>,
    ) -> Listener {
        Listener {
            key: EndpointKey {
                pid: 10,
                start_token: "start".to_string(),
                address_family: AddressFamily::Ipv4,
                address: IpAddr::from([127, 0, 0, 1]),
                scope_id: None,
                port: 8080,
            },
            owner_uid: None,
            process_name: None,
            working_directory: Measurement::unknown(),
            project_boundary: None,
            started_at,
            has_controlling_terminal,
        }
    }

    #[test]
    fn old_threshold_includes_exactly_sixty_days() {
        for (age, expected) in [
            (OLD_THRESHOLD_SECONDS - 1, false),
            (OLD_THRESHOLD_SECONDS, true),
            (OLD_THRESHOLD_SECONDS + 1, true),
        ] {
            let signals = evaluate_artifact_signals(
                &artifact(complete_time_at(age), ByteCount::Unknown),
                NOW,
            );
            assert_eq!(signals.old.is_some(), expected, "age={age}");
        }

        let evidence = evaluate_artifact_signals(
            &artifact(complete_time_at(OLD_THRESHOLD_SECONDS), ByteCount::Unknown),
            NOW,
        )
        .old
        .unwrap();
        assert_eq!(evidence.age_seconds, OLD_THRESHOLD_SECONDS);
        assert_eq!(evidence.threshold_seconds, OLD_THRESHOLD_SECONDS);
    }

    #[test]
    fn large_threshold_includes_exactly_one_gib_and_lower_bounds() {
        for (size, expected, lower_bound_only) in [
            (ByteCount::Exact(LARGE_THRESHOLD_BYTES - 1), false, false),
            (ByteCount::Exact(LARGE_THRESHOLD_BYTES), true, false),
            (ByteCount::AtLeast(LARGE_THRESHOLD_BYTES - 1), false, false),
            (ByteCount::AtLeast(LARGE_THRESHOLD_BYTES), true, true),
            (ByteCount::AtLeast(LARGE_THRESHOLD_BYTES + 1), true, true),
        ] {
            let signals = evaluate_artifact_signals(&artifact(Measurement::unknown(), size), NOW);
            assert_eq!(signals.large.is_some(), expected);
            if expected {
                assert_eq!(signals.large.unwrap().lower_bound_only, lower_bound_only);
            }
        }
    }

    #[test]
    fn detached_threshold_includes_exactly_one_day() {
        for (uptime, expected) in [
            (DETACHED_THRESHOLD_SECONDS - 1, false),
            (DETACHED_THRESHOLD_SECONDS, true),
            (DETACHED_THRESHOLD_SECONDS + 1, true),
        ] {
            let signals =
                evaluate_listener_signals(&listener(complete_time_at(uptime), Some(false)), NOW);
            assert_eq!(signals.detached.is_some(), expected, "uptime={uptime}");
        }
    }

    #[test]
    fn missing_partial_and_future_times_do_not_gain_old_or_detached() {
        let missing =
            evaluate_artifact_signals(&artifact(Measurement::unknown(), ByteCount::Unknown), NOW);
        assert!(missing.old.is_none());

        let partial = Measurement {
            value: Some(NOW - Duration::from_secs(OLD_THRESHOLD_SECONDS)),
            completeness: Completeness::Partial,
        };
        assert!(
            evaluate_artifact_signals(&artifact(partial.clone(), ByteCount::Unknown), NOW)
                .old
                .is_none()
        );
        assert!(
            evaluate_listener_signals(&listener(partial, Some(false)), NOW)
                .detached
                .is_none()
        );

        let future = Measurement {
            value: Some(NOW + Duration::from_secs(1)),
            completeness: Completeness::Complete,
        };
        assert!(
            evaluate_artifact_signals(&artifact(future.clone(), ByteCount::Unknown), NOW)
                .old
                .is_none()
        );
        assert!(
            evaluate_listener_signals(&listener(future, Some(false)), NOW)
                .detached
                .is_none()
        );
    }

    #[test]
    fn unknown_or_present_terminal_does_not_gain_detached() {
        let started_at = complete_time_at(DETACHED_THRESHOLD_SECONDS);
        assert!(
            evaluate_listener_signals(&listener(started_at.clone(), None), NOW)
                .detached
                .is_none()
        );
        assert!(
            evaluate_listener_signals(&listener(started_at, Some(true)), NOW)
                .detached
                .is_none()
        );
    }

    #[test]
    fn independent_labels_can_overlap_with_partial_measurements() {
        let partial_large_time = Measurement {
            value: Some(NOW - Duration::from_secs(OLD_THRESHOLD_SECONDS)),
            completeness: Completeness::Partial,
        };
        let artifact = artifact(
            partial_large_time,
            ByteCount::AtLeast(LARGE_THRESHOLD_BYTES),
        );
        let signals = evaluate_artifact_signals(&artifact, NOW);

        assert!(signals.large.is_some());
        assert!(signals.old.is_none());
    }
}
