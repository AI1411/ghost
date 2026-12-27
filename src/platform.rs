use std::{
    io,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceId(pub u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountEntry {
    pub device: Option<DeviceId>,
    pub root: PathBuf,
    pub mount_point: PathBuf,
    pub source: String,
    pub fs_type: String,
    pub bind: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountTable {
    entries: Vec<MountEntry>,
}

impl MountTable {
    pub fn new(mut entries: Vec<MountEntry>) -> Self {
        entries.sort_by_key(|entry| path_key(&entry.mount_point));
        Self { entries }
    }

    pub fn entries(&self) -> &[MountEntry] {
        &self.entries
    }

    pub fn nested_mounts(&self, root: &Path) -> Vec<&MountEntry> {
        self.entries
            .iter()
            .filter(|entry| {
                entry.mount_point != root && entry.mount_point.strip_prefix(root).is_ok()
            })
            .collect()
    }

    pub fn is_mount_point(&self, path: &Path) -> bool {
        self.entries.iter().any(|entry| entry.mount_point == path)
    }

    pub fn mount_for(&self, path: &Path) -> Option<&MountEntry> {
        self.entries
            .iter()
            .filter(|entry| path.strip_prefix(&entry.mount_point).is_ok())
            .max_by_key(|entry| path_key(&entry.mount_point).len())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountTableReport {
    pub table: MountTable,
    pub errors: Vec<String>,
}

fn path_key(path: &Path) -> Vec<u8> {
    path.as_os_str().as_encoded_bytes().to_vec()
}

fn decode_mount_field(value: &str) -> String {
    let mut output = String::new();
    let mut chars = value.chars();

    while let Some(ch) = chars.next() {
        if ch != '\\' {
            output.push(ch);
            continue;
        }

        let digits: String = chars.by_ref().take(3).collect();
        if digits.len() == 3 && digits.chars().all(|digit| digit.is_digit(8)) {
            if let Ok(byte) = u8::from_str_radix(&digits, 8) {
                output.push(char::from(byte));
                continue;
            }
        }
        output.push('\\');
        output.push_str(&digits);
    }

    output
}

fn linux_device_id(value: &str) -> Option<DeviceId> {
    let (major, minor) = value.split_once(':')?;
    let major = major.parse().ok()?;
    let minor = minor.parse().ok()?;
    Some(DeviceId(libc::makedev(major, minor) as u64))
}

pub fn parse_linux_mountinfo(input: &str) -> MountTableReport {
    let mut entries = Vec::new();
    let mut errors = Vec::new();

    for (index, line) in input.lines().enumerate() {
        let line_number = index + 1;
        let fields: Vec<&str> = line.split_whitespace().collect();
        let Some(separator) = fields.iter().position(|field| *field == "-") else {
            errors.push(format!("mountinfo line {line_number}: missing separator"));
            continue;
        };
        if separator < 5 || fields.len() <= separator + 2 {
            errors.push(format!("mountinfo line {line_number}: too few fields"));
            continue;
        }

        let root = PathBuf::from(decode_mount_field(fields[3]));
        let mount_point = PathBuf::from(decode_mount_field(fields[4]));
        entries.push(MountEntry {
            device: linux_device_id(fields[2]),
            bind: root != Path::new("/"),
            root,
            mount_point,
            source: decode_mount_field(fields[separator + 2]),
            fs_type: fields[separator + 1].to_string(),
        });
    }

    MountTableReport {
        table: MountTable::new(entries),
        errors,
    }
}

pub fn parse_macos_mount_output(input: &str) -> MountTableReport {
    let mut entries = Vec::new();
    let mut errors = Vec::new();

    for (index, line) in input.lines().enumerate() {
        let line_number = index + 1;
        let Some((source, rest)) = line.split_once(" on ") else {
            errors.push(format!("mount line {line_number}: missing ' on '"));
            continue;
        };
        let Some((mount_point, details)) = rest.rsplit_once(" (") else {
            errors.push(format!("mount line {line_number}: missing mount details"));
            continue;
        };
        let fs_type = details
            .trim_end_matches(')')
            .split(',')
            .next()
            .unwrap_or_default()
            .trim()
            .to_string();

        entries.push(MountEntry {
            device: None,
            root: PathBuf::from("/"),
            mount_point: PathBuf::from(mount_point),
            source: source.to_string(),
            fs_type,
            bind: false,
        });
    }

    MountTableReport {
        table: MountTable::new(entries),
        errors,
    }
}

#[cfg(target_os = "linux")]
pub fn system_mount_table() -> io::Result<MountTableReport> {
    Ok(parse_linux_mountinfo(&std::fs::read_to_string(
        "/proc/self/mountinfo",
    )?))
}

#[cfg(target_os = "macos")]
pub fn system_mount_table() -> io::Result<MountTableReport> {
    use std::os::unix::fs::MetadataExt;

    let output = std::process::Command::new("mount").output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "mount exited with {}",
            output.status
        )));
    }

    let mut report = parse_macos_mount_output(&String::from_utf8_lossy(&output.stdout));
    let entries = report
        .table
        .entries()
        .iter()
        .map(|entry| {
            let mut entry = entry.clone();
            if let Ok(metadata) = std::fs::metadata(&entry.mount_point) {
                entry.device = Some(DeviceId(metadata.dev()));
            }
            entry
        })
        .collect();
    report.table = MountTable::new(entries);
    Ok(report)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn system_mount_table() -> io::Result<MountTableReport> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "mount tables are supported only on Linux and macOS",
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkInspection {
    Clear,
    Symlink(PathBuf),
    Missing(PathBuf),
    Inaccessible { path: PathBuf, kind: io::ErrorKind },
}

impl LinkInspection {
    pub fn is_clear(&self) -> bool {
        self == &Self::Clear
    }
}

pub fn inspect_link_free(path: &Path) -> LinkInspection {
    let mut current = PathBuf::new();

    for component in path.components() {
        current.push(component.as_os_str());
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return LinkInspection::Symlink(current);
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return LinkInspection::Missing(current);
            }
            Err(error) => {
                return LinkInspection::Inaccessible {
                    path: current,
                    kind: error.kind(),
                };
            }
        }
    }

    LinkInspection::Clear
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_mountinfo_detects_bind_and_regular_child_mounts() {
        let report = parse_linux_mountinfo(
            "36 35 8:1 / / rw,relatime - ext4 /dev/sda1 rw\n\
             40 36 8:1 /data /home/user/dev/bind rw,relatime - ext4 /dev/sda1 rw\n\
             41 36 8:2 / /home/user/dev/volume rw,relatime - ext4 /dev/sdb1 rw\n",
        );

        assert!(report.errors.is_empty());
        let root = Path::new("/home/user/dev");
        let nested = report.table.nested_mounts(root);
        assert_eq!(nested.len(), 2);
        assert!(nested[0].bind);
        let root_device = report
            .table
            .entries()
            .iter()
            .find(|entry| entry.mount_point == Path::new("/"))
            .and_then(|entry| entry.device);
        assert_eq!(nested[0].device, root_device);
        assert_ne!(nested[1].device, nested[0].device);
        assert!(!nested[1].bind);
        assert!(report
            .table
            .is_mount_point(Path::new("/home/user/dev/volume")));
    }

    #[test]
    fn explicit_child_mount_is_not_nested_under_itself() {
        let report = parse_linux_mountinfo(
            "36 35 8:1 / / rw,relatime - ext4 /dev/sda1 rw\n\
             41 36 8:2 / /mnt/other rw,relatime - ext4 /dev/sdb1 rw\n",
        );

        assert!(report
            .table
            .nested_mounts(Path::new("/mnt/other"))
            .is_empty());
        assert_eq!(
            report
                .table
                .mount_for(Path::new("/mnt/other/project"))
                .map(|entry| entry.mount_point.as_path()),
            Some(Path::new("/mnt/other"))
        );
    }

    #[test]
    fn mount_table_order_is_deterministic() {
        let report = parse_linux_mountinfo(
            "41 36 8:2 / /z rw - ext4 /dev/sdb1 rw\n\
             40 36 8:1 / /a rw - ext4 /dev/sda1 rw\n",
        );

        assert_eq!(
            report
                .table
                .entries()
                .iter()
                .map(|entry| entry.mount_point.as_path())
                .collect::<Vec<_>>(),
            [Path::new("/a"), Path::new("/z")]
        );
    }

    #[test]
    fn macos_mount_output_uses_common_shape() {
        let report = parse_macos_mount_output(
            "/dev/disk1s1 on / (apfs, local, journaled)\n\
             /dev/disk1s4 on /System/Volumes/Data (apfs, local, noexec, journaled)\n",
        );

        assert!(report.errors.is_empty());
        assert_eq!(report.table.entries().len(), 2);
        assert_eq!(report.table.entries()[0].fs_type, "apfs");
    }

    #[cfg(unix)]
    #[test]
    fn link_inspection_does_not_follow_intermediate_links() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().canonicalize().expect("canonical tempdir");
        let target = root.join("target");
        let link = root.join("link");
        std::fs::create_dir(&target).expect("target");
        symlink(&target, &link).expect("symlink");

        assert_eq!(
            inspect_link_free(&link.join("inside")),
            LinkInspection::Symlink(link)
        );
    }

    #[cfg(unix)]
    #[test]
    fn circular_links_are_reported_without_resolution() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().canonicalize().expect("canonical tempdir");
        let first = root.join("first");
        let second = root.join("second");
        symlink(&second, &first).expect("first link");
        symlink(&first, &second).expect("second link");

        assert_eq!(
            inspect_link_free(&first.join("child")),
            LinkInspection::Symlink(first)
        );
    }

    #[test]
    fn missing_component_is_reported() {
        let temp = tempfile::tempdir().expect("tempdir");
        let missing = temp
            .path()
            .canonicalize()
            .expect("canonical tempdir")
            .join("missing");

        assert_eq!(
            inspect_link_free(&missing),
            LinkInspection::Missing(missing)
        );
    }
}
