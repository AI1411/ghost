use std::{
    cmp::Reverse,
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use crate::{display::sanitize_path_bytes, domain::ByteCount, runtime::DiskScanStatus};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Baseline {
    sizes: BTreeMap<PathBuf, BaselineEntry>,
    complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BaselineEntry {
    size: ByteCount,
    missing: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sample {
    Measured(ByteCount),
    Absent,
    Unknown,
}

impl Sample {
    fn bytes(self) -> Option<u64> {
        match self {
            Self::Measured(ByteCount::Exact(size)) => Some(size),
            Self::Absent => Some(0),
            _ => None,
        }
    }
}

pub(crate) struct Change<'a> {
    pub path: &'a Path,
    pub before: Sample,
    pub after: Sample,
}

impl Change<'_> {
    pub fn key(&self) -> String {
        format!("change:{}", super::artifact_key(self.path))
    }

    pub fn delta(&self) -> Option<i128> {
        Some(i128::from(self.after.bytes()?) - i128::from(self.before.bytes()?))
    }
}

impl Baseline {
    pub(super) fn capture(status: &DiskScanStatus) -> Option<Self> {
        let (artifacts, complete) = match status {
            DiskScanStatus::Success { artifacts, .. } => (artifacts, true),
            DiskScanStatus::Partial { artifacts, .. } => (artifacts, false),
            _ => return None,
        };
        Some(Self {
            sizes: artifacts
                .iter()
                .map(|a| {
                    (
                        a.path.clone(),
                        BaselineEntry {
                            size: a.size,
                            missing: false,
                        },
                    )
                })
                .collect(),
            complete,
        })
    }

    // A missing manifest can remove a still-existing directory from detection.
    // Verify only unmatched paths once at completion, never during rendering.
    pub(super) fn verify_missing(&mut self, artifacts: &[crate::domain::Artifact]) {
        use crate::platform::{inspect_link_free, LinkInspection};
        let present = artifacts
            .iter()
            .map(|a| a.path.as_path())
            .collect::<std::collections::HashSet<_>>();
        for (path, entry) in &mut self.sizes {
            entry.missing = !present.contains(path.as_path())
                && matches!(inspect_link_free(path), LinkInspection::Missing(_));
        }
    }

    fn compare<'a>(&'a self, status: &'a DiskScanStatus, query: &str) -> Vec<Change<'a>> {
        let (artifacts, missing) = match status {
            DiskScanStatus::Success { artifacts, .. } => (artifacts, Sample::Absent),
            DiskScanStatus::Partial { artifacts, .. } => (artifacts, Sample::Unknown),
            _ => return Vec::new(),
        };
        let mut pairs: BTreeMap<&Path, _> = self
            .sizes
            .iter()
            .map(|(path, entry)| {
                let after = if entry.missing {
                    missing
                } else {
                    Sample::Unknown
                };
                (path.as_path(), (Sample::Measured(entry.size), after))
            })
            .collect();
        let initial = if self.complete {
            Sample::Absent
        } else {
            Sample::Unknown
        };
        for artifact in artifacts {
            pairs.entry(&artifact.path).or_insert((initial, missing)).1 =
                Sample::Measured(artifact.size);
        }
        let query = query.to_lowercase();
        let mut rows: Vec<_> = pairs
            .into_iter()
            .filter(|(path, _)| {
                query.is_empty() || sanitize_path_bytes(path).to_lowercase().contains(&query)
            })
            .map(|(path, (before, after))| Change {
                path,
                before,
                after,
            })
            .collect();
        rows.sort_by_key(|row| Reverse(row.delta()));
        rows
    }
}

impl super::RenderSnapshot {
    pub(crate) fn change_detail(&self, key: &str, width: usize) -> Vec<String> {
        let Some(row) = self.changes().into_iter().find(|row| row.key() == key) else {
            return vec!["Comparison unavailable".into()];
        };
        let mut lines = vec!["CHANGE DETAIL".to_string()];
        lines.extend(crate::display::wrap_cells(
            &sanitize_path_bytes(row.path),
            width,
        ));
        for (label, sample) in [("Before", row.before), ("Now", row.after)] {
            let size = match sample {
                Sample::Absent => "absent".to_string(),
                Sample::Unknown => "unknown".to_string(),
                Sample::Measured(bytes) => crate::summary::format_byte_count(bytes),
            };
            lines.extend(crate::display::wrap_cells(
                &format!("{label}: {size}"),
                width,
            ));
        }
        lines
    }

    pub(crate) fn changes(&self) -> Vec<Change<'_>> {
        self.changes_for_query(self.interaction.active_search())
    }

    pub(super) fn changes_for_query(&self, query: &str) -> Vec<Change<'_>> {
        self.interaction
            .baseline
            .as_ref()
            .map(|baseline| baseline.compare(&self.disk, query))
            .unwrap_or_default()
    }
}

impl super::AppController {
    pub(super) fn handle_comparison(&mut self, input: super::AppInput) -> Vec<super::AppAction> {
        use super::{AppAction, AppInput, AppTab, StorageView};
        if self.interaction.tab != AppTab::Storage || self.interaction.detail_key.is_some() {
            return Vec::new();
        }
        let comparing = self.interaction.storage_view == StorageView::Changes;
        match input {
            AppInput::SetBaseline => {
                let Some(baseline) = Baseline::capture(&self.runtime.disk.status) else {
                    return Vec::new();
                };
                self.interaction.baseline = Some(std::sync::Arc::new(baseline));
                self.change_storage_view(StorageView::Changes);
            }
            AppInput::ClearBaseline => {
                self.interaction.baseline = None;
                if comparing {
                    self.change_storage_view(StorageView::Artifacts);
                }
            }
            AppInput::ToggleChanges if comparing => {
                self.change_storage_view(StorageView::Artifacts)
            }
            AppInput::ToggleChanges if self.interaction.baseline.is_some() => {
                self.change_storage_view(StorageView::Changes)
            }
            _ => return Vec::new(),
        }
        vec![AppAction::Render(Box::new(self.snapshot()))]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::ArtifactKind;
    use std::time::UNIX_EPOCH;

    fn scan(entries: &[(&str, ByteCount)], partial: bool) -> DiskScanStatus {
        let artifacts = entries
            .iter()
            .map(|(path, size)| {
                crate::test_support::artifact(path, ArtifactKind::BuildOutput, *size, None, None)
            })
            .collect();
        if partial {
            DiskScanStatus::Partial {
                artifacts,
                observed_at: UNIX_EPOCH,
                issues: vec![],
            }
        } else {
            DiskScanStatus::Success {
                artifacts,
                observed_at: UNIX_EPOCH,
            }
        }
    }

    #[test]
    fn growth_order_includes_new_removed_and_unknown_sizes() {
        use ByteCount::{AtLeast, Exact};
        let mut baseline = Baseline::capture(&scan(
            &[("gone", Exact(9)), ("a", Exact(1)), ("b", AtLeast(3))],
            false,
        ))
        .unwrap();
        let current = scan(
            &[("new", Exact(2)), ("a", Exact(u64::MAX)), ("b", Exact(6))],
            false,
        );
        if let DiskScanStatus::Success { artifacts, .. } = &current {
            baseline.verify_missing(artifacts);
        }
        let rows = baseline.compare(&current, "");
        assert_eq!(
            rows.iter().map(Change::delta).collect::<Vec<_>>(),
            [Some(i128::from(u64::MAX) - 1), Some(2), Some(-9), None]
        );
        assert_eq!(rows[1].before, Sample::Absent);
        assert_eq!(rows[2].after, Sample::Absent);
    }

    #[test]
    fn loss_of_detection_is_not_proof_of_removal() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().canonicalize().unwrap().join("target");
        std::fs::create_dir(&target).unwrap();
        let mut baseline = Baseline::capture(&scan(
            &[(target.to_str().unwrap(), ByteCount::Exact(42))],
            false,
        ))
        .unwrap();
        let empty = scan(&[], false);
        baseline.verify_missing(&[]);
        assert_eq!(baseline.compare(&empty, "")[0].delta(), None);
        std::fs::remove_dir(&target).unwrap();
        baseline.verify_missing(&[]);
        assert_eq!(baseline.compare(&empty, "")[0].delta(), Some(-42));
    }

    #[test]
    fn incomplete_scans_cannot_prove_absence() {
        let partial = scan(&[], true);
        let full = scan(&[("target", ByteCount::Exact(42))], false);
        for (before, after) in [(&partial, &full), (&full, &partial)] {
            let baseline = Baseline::capture(before).unwrap();
            assert_eq!(baseline.compare(after, "target")[0].delta(), None);
        }
    }
}
