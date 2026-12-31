use std::{net::IpAddr, path::PathBuf, time::SystemTime};

use crate::domain::{
    AddressFamily, Artifact, ArtifactKind, ByteCount, DetectionReason, EndpointKey, Listener,
    Measurement,
};

pub(crate) fn artifact(
    path: &str,
    kind: ArtifactKind,
    size: ByteCount,
    modified: Option<SystemTime>,
    boundary: Option<&str>,
) -> Artifact {
    Artifact {
        path: PathBuf::from(path),
        kind,
        detection_reason: DetectionReason::NodeModulesWithPackageJson,
        size,
        latest_modified: match modified {
            Some(modified) => Measurement::complete(modified),
            None => Measurement::unknown(),
        },
        directories: Default::default(),
        shared_files: false,
        cleanup_protected: false,
        project_boundary: boundary.map(PathBuf::from),
    }
}

pub(crate) fn listener(port: u16, pid: u32, start_token: &str, boundary: Option<&str>) -> Listener {
    Listener {
        key: EndpointKey {
            pid,
            start_token: start_token.to_string(),
            address_family: AddressFamily::Ipv4,
            address: IpAddr::from([127, 0, 0, 1]),
            scope_id: None,
            port,
        },
        owner_uid: None,
        process_name: None,
        working_directory: Measurement::unknown(),
        project_boundary: boundary.map(PathBuf::from),
        started_at: Measurement::unknown(),
        has_controlling_terminal: None,
    }
}
