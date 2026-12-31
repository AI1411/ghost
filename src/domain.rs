use std::{net::IpAddr, path::PathBuf, time::SystemTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ByteCount {
    Exact(u64),
    AtLeast(u64),
    Unknown,
}

impl std::ops::Add for ByteCount {
    type Output = Self;

    fn add(self, other: Self) -> Self::Output {
        match (self, other) {
            (Self::Unknown, Self::Unknown) => Self::Unknown,
            (Self::Unknown, Self::Exact(value))
            | (Self::Exact(value), Self::Unknown)
            | (Self::Unknown, Self::AtLeast(value))
            | (Self::AtLeast(value), Self::Unknown) => Self::AtLeast(value),
            (Self::Exact(left), Self::Exact(right)) => left
                .checked_add(right)
                .map(Self::Exact)
                .unwrap_or(Self::AtLeast(u64::MAX)),
            (Self::AtLeast(left), Self::Exact(right))
            | (Self::Exact(left), Self::AtLeast(right))
            | (Self::AtLeast(left), Self::AtLeast(right)) => left
                .checked_add(right)
                .map(Self::AtLeast)
                .unwrap_or(Self::AtLeast(u64::MAX)),
        }
    }
}

impl Default for ByteCount {
    fn default() -> Self {
        Self::ZERO
    }
}

impl ByteCount {
    pub const ZERO: Self = Self::Exact(0);

    pub fn total<I>(values: I) -> Self
    where
        I: IntoIterator<Item = Self>,
    {
        let mut total = Self::ZERO;
        let mut saw_value = false;
        let mut saw_known = false;

        for value in values {
            saw_value = true;
            saw_known |= value != Self::Unknown;
            total = total + value;
        }

        if saw_value && !saw_known {
            Self::Unknown
        } else {
            total
        }
    }

    pub fn lower_bound(self) -> Option<u64> {
        match self {
            Self::Exact(value) | Self::AtLeast(value) => Some(value),
            Self::Unknown => None,
        }
    }

    pub fn is_exact_zero(self) -> bool {
        self == Self::ZERO
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Completeness {
    Complete,
    Partial,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Measurement<T> {
    pub value: Option<T>,
    pub completeness: Completeness,
}

impl<T> Measurement<T> {
    pub fn complete(value: T) -> Self {
        Self {
            value: Some(value),
            completeness: Completeness::Complete,
        }
    }

    pub fn partial(value: Option<T>) -> Self {
        Self {
            value,
            completeness: Completeness::Partial,
        }
    }

    pub fn unknown() -> Self {
        Self {
            value: None,
            completeness: Completeness::Partial,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Observation<T> {
    NotStarted,
    InProgress,
    Success {
        value: T,
        observed_at: SystemTime,
    },
    Partial {
        value: T,
        observed_at: SystemTime,
        issues: Vec<IssueDetail>,
    },
    Failure {
        observed_at: SystemTime,
        issues: Vec<IssueDetail>,
    },
    Stale {
        value: T,
        last_success_at: SystemTime,
        failed_at: SystemTime,
        issues: Vec<IssueDetail>,
    },
}

impl<T> Observation<T> {
    pub fn value(&self) -> Option<&T> {
        match self {
            Self::Success { value, .. }
            | Self::Partial { value, .. }
            | Self::Stale { value, .. } => Some(value),
            Self::NotStarted | Self::InProgress | Self::Failure { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueDetail {
    pub source: IssueSource,
    pub operation: String,
    pub subject: IssueSubject,
    pub cause: IssueCause,
    pub impact: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IssueSource {
    Scope,
    Storage,
    Ports,
    Volume,
    Runtime,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum IssueSubject {
    Path(PathBuf),
    Process(u32),
    System(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum IssueCause {
    PermissionDenied,
    NotFound,
    Unsupported,
    InvalidData,
    Timeout,
    Overflow,
    Other(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ArtifactKind {
    Dependencies,
    BuildOutput,
    ToolCache,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DetectionReason {
    NodeModulesWithPackageJson,
    VenvWithPyvenvCfg,
    NextWithPackageJson,
    CargoTargetWithManifest,
    KnownToolCache,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryUsage {
    pub name: PathBuf,
    pub children: Vec<usize>,
    pub direct_files: u64,
    pub total: ByteCount,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    pub directories: std::sync::Arc<[DirectoryUsage]>,
    pub path: PathBuf,
    pub kind: ArtifactKind,
    pub detection_reason: DetectionReason,
    pub size: ByteCount,
    pub latest_modified: Measurement<SystemTime>,
    pub shared_files: bool,
    pub cleanup_protected: bool,
    pub project_boundary: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EndpointKey {
    pub pid: u32,
    pub start_token: String,
    pub address_family: AddressFamily,
    pub address: IpAddr,
    pub scope_id: Option<u32>,
    pub port: u16,
}

impl PartialOrd for EndpointKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for EndpointKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.port
            .cmp(&other.port)
            .then_with(|| self.pid.cmp(&other.pid))
            .then_with(|| self.start_token.cmp(&other.start_token))
            .then_with(|| self.address_family.cmp(&other.address_family))
            .then_with(|| self.address.cmp(&other.address))
            .then_with(|| self.scope_id.cmp(&other.scope_id))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AddressFamily {
    Ipv4,
    Ipv6,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listener {
    pub key: EndpointKey,
    pub owner_uid: Option<u32>,
    pub process_name: Option<String>,
    pub working_directory: Measurement<PathBuf>,
    pub project_boundary: Option<PathBuf>,
    pub started_at: Measurement<SystemTime>,
    pub has_controlling_terminal: Option<bool>,
}

#[cfg(test)]
mod tests {
    use std::time::UNIX_EPOCH;

    use super::*;

    #[test]
    fn byte_count_addition_table() {
        let cases = [
            (
                ByteCount::Exact(0),
                ByteCount::Exact(0),
                ByteCount::Exact(0),
            ),
            (
                ByteCount::Exact(2),
                ByteCount::Exact(3),
                ByteCount::Exact(5),
            ),
            (
                ByteCount::AtLeast(2),
                ByteCount::Exact(3),
                ByteCount::AtLeast(5),
            ),
            (
                ByteCount::AtLeast(2),
                ByteCount::AtLeast(3),
                ByteCount::AtLeast(5),
            ),
            (
                ByteCount::Unknown,
                ByteCount::Exact(0),
                ByteCount::AtLeast(0),
            ),
            (
                ByteCount::Exact(4),
                ByteCount::Unknown,
                ByteCount::AtLeast(4),
            ),
            (
                ByteCount::Unknown,
                ByteCount::AtLeast(4),
                ByteCount::AtLeast(4),
            ),
            (
                ByteCount::Exact(u64::MAX),
                ByteCount::Exact(1),
                ByteCount::AtLeast(u64::MAX),
            ),
        ];

        for (left, right, expected) in cases {
            assert_eq!(left + right, expected, "{left:?} + {right:?}");
        }
    }

    #[test]
    fn byte_count_total_distinguishes_empty_unknown_and_overflow() {
        assert_eq!(ByteCount::total([]), ByteCount::Exact(0));
        assert_eq!(
            ByteCount::total([ByteCount::Unknown, ByteCount::Unknown]),
            ByteCount::Unknown
        );
        assert_eq!(
            ByteCount::total([ByteCount::Exact(12), ByteCount::Unknown]),
            ByteCount::AtLeast(12)
        );
        assert_eq!(
            ByteCount::total([
                ByteCount::Exact(u64::MAX),
                ByteCount::Exact(2),
                ByteCount::Exact(0)
            ]),
            ByteCount::AtLeast(u64::MAX)
        );
    }

    #[test]
    fn endpoint_key_includes_ipv6_scope() {
        let base = EndpointKey {
            pid: 42,
            start_token: "start".to_string(),
            address_family: AddressFamily::Ipv6,
            address: IpAddr::from(std::net::Ipv6Addr::LOCALHOST),
            scope_id: Some(1),
            port: 8080,
        };
        let other_scope = EndpointKey {
            scope_id: Some(2),
            ..base.clone()
        };

        assert_ne!(base, other_scope);
    }

    #[test]
    fn artifact_keeps_size_and_time_accuracy_independent() {
        let artifact = Artifact {
            path: PathBuf::from("/tmp/project/node_modules"),
            kind: ArtifactKind::Dependencies,
            detection_reason: DetectionReason::NodeModulesWithPackageJson,
            size: ByteCount::Unknown,
            latest_modified: Measurement::complete(UNIX_EPOCH),
            directories: Default::default(),
            shared_files: false,
            cleanup_protected: false,
            project_boundary: Some(PathBuf::from("/tmp/project")),
        };

        assert_eq!(artifact.size, ByteCount::Unknown);
        assert_eq!(
            artifact.latest_modified.completeness,
            Completeness::Complete
        );
    }
    #[test]
    fn endpoint_keys_order_by_port_before_address() {
        let mut keys = [
            EndpointKey {
                pid: 10,
                start_token: "start".to_string(),
                address_family: AddressFamily::Ipv4,
                address: IpAddr::from([10, 0, 0, 2]),
                scope_id: None,
                port: 9000,
            },
            EndpointKey {
                pid: 10,
                start_token: "start".to_string(),
                address_family: AddressFamily::Ipv4,
                address: IpAddr::from([192, 0, 2, 1]),
                scope_id: None,
                port: 8000,
            },
        ];
        keys.sort();
        assert_eq!(keys[0].port, 8000);
        assert_eq!(keys[1].port, 9000);
    }
}
