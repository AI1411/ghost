use std::{
    collections::BTreeMap,
    fs, io,
    net::{IpAddr, Ipv6Addr},
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

use crate::{
    domain::{
        AddressFamily, EndpointKey, IssueCause, IssueDetail, IssueSource, IssueSubject, Listener,
        Measurement,
    },
    listeners::deduplicate_listeners,
    tcp_table::{parse_proc_net_tcp, TcpSocketEntry},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxPortsReport {
    pub listeners: Vec<Listener>,
    pub process_count: usize,
    pub listener_count: usize,
    pub issues: Vec<IssueDetail>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LinuxProcess {
    pid: u32,
    effective_uid: u32,
    start_ticks: u64,
    comm: String,
    tty_nr: i64,
    cwd: Measurement<PathBuf>,
    socket_inodes: Vec<u64>,
}

pub fn scan_linux_listeners(
    proc_root: &Path,
    tcp_input: &str,
    tcp6_input: &str,
    if_inet6_input: &str,
    effective_uid: u32,
    boot_time_secs: u64,
    clock_ticks_per_second: u64,
) -> LinuxPortsReport {
    let tcp4 = parse_proc_net_tcp(tcp_input, AddressFamily::Ipv4);
    let tcp6 = parse_proc_net_tcp(tcp6_input, AddressFamily::Ipv6);
    let mut issues = Vec::new();
    for error in tcp4.errors.iter().chain(&tcp6.errors) {
        issues.push(system_issue(
            "parse tcp table",
            IssueCause::InvalidData,
            error.clone(),
        ));
    }

    let interface_indexes = parse_if_inet6(if_inet6_input);
    let (processes, process_issues) = scan_processes(proc_root, effective_uid);
    issues.extend(process_issues);

    let mut by_inode: BTreeMap<u64, Vec<&LinuxProcess>> = BTreeMap::new();
    for process in &processes {
        for inode in &process.socket_inodes {
            by_inode.entry(*inode).or_default().push(process);
        }
    }

    let mut listeners = Vec::new();
    for entry in tcp4.entries.iter().chain(&tcp6.entries) {
        if entry.uid != effective_uid {
            continue;
        }
        let Some(processes) = by_inode.get(&entry.inode) else {
            issues.push(system_issue(
                "match socket inode",
                IssueCause::NotFound,
                format!("socket inode {} has no owned process fd", entry.inode),
            ));
            continue;
        };
        for process in processes {
            if process.effective_uid == effective_uid {
                listeners.push(listener_from(
                    process,
                    entry,
                    scope_id_for(entry.address, &interface_indexes),
                    boot_time_secs,
                    clock_ticks_per_second,
                ));
            }
        }
    }
    listeners.sort_by(|left, right| left.key.cmp(&right.key));
    let inventory = deduplicate_listeners(listeners);

    LinuxPortsReport {
        listeners: inventory.listeners,
        process_count: inventory.process_count,
        listener_count: inventory.listener_count,
        issues,
    }
}

fn scan_processes(proc_root: &Path, effective_uid: u32) -> (Vec<LinuxProcess>, Vec<IssueDetail>) {
    scan_processes_with_hook(proc_root, effective_uid, |_| {})
}

fn scan_processes_with_hook(
    proc_root: &Path,
    effective_uid: u32,
    before_fd_scan: impl Fn(u32),
) -> (Vec<LinuxProcess>, Vec<IssueDetail>) {
    let mut processes = Vec::new();
    let mut issues = Vec::new();
    let entries = match fs::read_dir(proc_root) {
        Ok(entries) => entries,
        Err(error) => {
            issues.push(system_issue(
                "read proc directory",
                issue_cause(&error),
                format!("cannot read {}: {error}", proc_root.display()),
            ));
            return (processes, issues);
        }
    };

    let mut pids = entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        .collect::<Vec<_>>();
    pids.sort_unstable();

    for pid in pids {
        let process_dir = proc_root.join(pid.to_string());
        let before_contents = match fs::read(process_dir.join("stat")) {
            Ok(contents) => contents,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                issues.push(process_error(pid, "read stat", error));
                continue;
            }
        };
        let before = match parse_proc_stat(&before_contents) {
            Ok(parsed) => parsed,
            Err(error) => {
                issues.push(process_issue(
                    pid,
                    "parse stat",
                    IssueCause::InvalidData,
                    error,
                ));
                continue;
            }
        };
        let process_effective_uid = match read_effective_uid(&process_dir) {
            Ok(uid) => uid,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                issues.push(process_error(pid, "read effective uid", error));
                continue;
            }
        };
        if process_effective_uid != effective_uid {
            continue;
        }

        before_fd_scan(pid);

        let mut socket_inodes = Vec::new();
        match fs::read_dir(process_dir.join("fd")) {
            Ok(fds) => {
                let mut fd_error_reported = false;
                for fd in fds.filter_map(Result::ok) {
                    let target = match fs::read_link(fd.path()) {
                        Ok(target) => target,
                        Err(error) => {
                            if !fd_error_reported {
                                issues.push(process_error(pid, "read fd link", error));
                                fd_error_reported = true;
                            }
                            continue;
                        }
                    };
                    if let Some(inode) = parse_socket_inode(&target) {
                        if !socket_inodes.contains(&inode) {
                            socket_inodes.push(inode);
                        }
                    }
                }
            }
            Err(error) => issues.push(process_error(pid, "read fd directory", error)),
        }

        let cwd = match fs::read_link(process_dir.join("cwd")) {
            Ok(path) => Measurement::complete(path),
            Err(_) => Measurement::unknown(),
        };

        let after_contents = match fs::read(process_dir.join("stat")) {
            Ok(contents) => contents,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                issues.push(process_error(pid, "recheck stat", error));
                continue;
            }
        };
        let after = match parse_proc_stat(&after_contents) {
            Ok(parsed) => parsed,
            Err(error) => {
                issues.push(process_issue(
                    pid,
                    "parse rechecked stat",
                    IssueCause::InvalidData,
                    error,
                ));
                continue;
            }
        };
        if before.start_ticks != after.start_ticks {
            continue;
        }

        processes.push(LinuxProcess {
            pid,
            effective_uid: process_effective_uid,
            start_ticks: after.start_ticks,
            comm: after.comm,
            tty_nr: after.tty_nr,
            cwd,
            socket_inodes,
        });
    }

    (processes, issues)
}

fn listener_from(
    process: &LinuxProcess,
    entry: &TcpSocketEntry,
    scope_id: Option<u32>,
    boot_time_secs: u64,
    clock_ticks_per_second: u64,
) -> Listener {
    let started_at = if clock_ticks_per_second == 0 {
        Measurement::unknown()
    } else {
        let seconds = process.start_ticks / clock_ticks_per_second;
        let nanos = ((process.start_ticks % clock_ticks_per_second) as u128 * 1_000_000_000
            / u128::from(clock_ticks_per_second)) as u64;
        Measurement::complete(
            UNIX_EPOCH
                + Duration::from_secs(boot_time_secs)
                + Duration::from_secs(seconds)
                + Duration::from_nanos(nanos),
        )
    };

    Listener {
        key: EndpointKey {
            pid: process.pid,
            start_token: process.start_ticks.to_string(),
            address_family: entry.address_family,
            address: entry.address,
            scope_id,
            port: entry.port,
        },
        owner_uid: Some(entry.uid),
        process_name: Some(process.comm.clone()),
        working_directory: process.cwd.clone(),
        project_boundary: None,
        started_at,
        has_controlling_terminal: Some(process.tty_nr != 0),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedProcStat {
    comm: String,
    tty_nr: i64,
    start_ticks: u64,
}

fn parse_proc_stat(contents: &[u8]) -> Result<ParsedProcStat, String> {
    let open = contents
        .iter()
        .position(|byte| *byte == b'(')
        .ok_or_else(|| "missing comm opening parenthesis".to_string())?;
    let close = contents
        .iter()
        .rposition(|byte| *byte == b')')
        .ok_or_else(|| "missing comm closing parenthesis".to_string())?;
    if close <= open {
        return Err("invalid comm delimiters".to_string());
    }
    let comm = String::from_utf8_lossy(&contents[open + 1..close]).into_owned();
    let fields: Vec<&[u8]> = contents[close + 1..]
        .split(|byte| byte.is_ascii_whitespace())
        .filter(|field| !field.is_empty())
        .collect();
    if fields.len() <= 19 {
        return Err("too few stat fields".to_string());
    }
    let tty_nr = parse_ascii_number(fields[4], "tty_nr")?;
    let start_ticks = parse_ascii_number(fields[19], "starttime")?;
    Ok(ParsedProcStat {
        comm,
        tty_nr,
        start_ticks,
    })
}

fn parse_ascii_number<T>(field: &[u8], name: &str) -> Result<T, String>
where
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    let text = std::str::from_utf8(field).map_err(|_| format!("invalid {name} encoding"))?;
    text.parse()
        .map_err(|error| format!("invalid {name} '{text}': {error}"))
}

fn read_effective_uid(process_dir: &Path) -> io::Result<u32> {
    let status = fs::read_to_string(process_dir.join("status"))?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            let fields: Vec<&str> = rest.split_whitespace().collect();
            if let Some(uid) = fields.get(1) {
                return uid.parse().map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "invalid effective uid")
                });
            }
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "missing Uid status",
    ))
}

pub fn parse_if_inet6(input: &str) -> BTreeMap<Ipv6Addr, Vec<u32>> {
    let mut interfaces: BTreeMap<Ipv6Addr, Vec<u32>> = BTreeMap::new();
    for line in input.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 6 || fields[0].len() != 32 {
            continue;
        }
        let Ok(address) = parse_if_inet6_address(fields[0]) else {
            continue;
        };
        let Ok(index) = u32::from_str_radix(fields[1], 16) else {
            continue;
        };
        let indexes = interfaces.entry(address).or_default();
        if !indexes.contains(&index) {
            indexes.push(index);
        }
    }
    interfaces
}

fn parse_if_inet6_address(hex: &str) -> Result<Ipv6Addr, String> {
    let mut bytes = [0u8; 16];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16)
            .map_err(|_| format!("invalid inet6 address '{hex}'"))?;
    }
    Ok(Ipv6Addr::from(bytes))
}

fn scope_id_for(address: IpAddr, interface_indexes: &BTreeMap<Ipv6Addr, Vec<u32>>) -> Option<u32> {
    let IpAddr::V6(address) = address else {
        return None;
    };
    let indexes = interface_indexes.get(&address)?;
    (indexes.len() == 1).then(|| indexes[0])
}

fn parse_socket_inode(target: &Path) -> Option<u64> {
    let text = target.to_str()?;
    let inode = text.strip_prefix("socket:[")?.strip_suffix(']')?;
    inode.parse().ok()
}

pub fn parse_boot_time(proc_stat_input: &str) -> Option<u64> {
    proc_stat_input.lines().find_map(|line| {
        line.strip_prefix("btime ")?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    })
}

fn process_error(pid: u32, operation: &str, error: io::Error) -> IssueDetail {
    process_issue(pid, operation, issue_cause(&error), error.to_string())
}

fn process_issue(pid: u32, operation: &str, cause: IssueCause, impact: String) -> IssueDetail {
    IssueDetail {
        source: IssueSource::Ports,
        operation: operation.to_string(),
        subject: IssueSubject::Process(pid),
        cause,
        impact,
    }
}

fn system_issue(operation: &str, cause: IssueCause, impact: String) -> IssueDetail {
    IssueDetail {
        source: IssueSource::Ports,
        operation: operation.to_string(),
        subject: IssueSubject::System("linux-proc"),
        cause,
        impact,
    }
}

fn issue_cause(error: &io::Error) -> IssueCause {
    match error.kind() {
        io::ErrorKind::PermissionDenied => IssueCause::PermissionDenied,
        io::ErrorKind::NotFound => IssueCause::NotFound,
        io::ErrorKind::InvalidData => IssueCause::InvalidData,
        _ => IssueCause::Other(error.kind().to_string()),
    }
}

#[cfg(target_os = "linux")]
pub fn scan_current_linux_listeners() -> io::Result<LinuxPortsReport> {
    let proc_root = Path::new("/proc");
    let tcp_input = fs::read_to_string(proc_root.join("net/tcp"))?;
    let tcp6_input = match fs::read_to_string(proc_root.join("net/tcp6")) {
        Ok(contents) => contents,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error),
    };
    let if_inet6_input = match fs::read_to_string(proc_root.join("net/if_inet6")) {
        Ok(contents) => contents,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error),
    };
    let proc_stat = fs::read_to_string(proc_root.join("stat"))?;
    let boot_time_secs = parse_boot_time(&proc_stat)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing btime in /proc/stat"))?;
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if ticks <= 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid clock ticks per second",
        ));
    }
    let effective_uid = unsafe { libc::geteuid() };
    Ok(scan_linux_listeners(
        proc_root,
        &tcp_input,
        &tcp6_input,
        &if_inet6_input,
        effective_uid,
        boot_time_secs,
        ticks as u64,
    ))
}

trait EndpointKeyOrder {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering;
}

impl EndpointKeyOrder for EndpointKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (
            self.pid,
            &self.start_token,
            self.port,
            address_sort_key(self.address),
        )
            .cmp(&(
                other.pid,
                &other.start_token,
                other.port,
                address_sort_key(other.address),
            ))
    }
}

fn address_sort_key(address: IpAddr) -> (u8, Vec<u8>) {
    match address {
        IpAddr::V4(value) => (4, value.octets().to_vec()),
        IpAddr::V6(value) => (6, value.octets().to_vec()),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use tempfile::TempDir;

    use crate::domain::Completeness;

    use super::*;

    fn stat(comm: &str, tty_nr: i64, start_ticks: u64) -> String {
        format!("123 ({comm}) S 1 2 3 {tty_nr} 4 5 0 0 0 0 0 0 0 0 0 0 20 0 {start_ticks} 0 0")
    }

    #[allow(clippy::too_many_arguments)]
    fn write_process(
        proc_root: &Path,
        pid: u32,
        uid: u32,
        comm: &str,
        tty_nr: i64,
        start_ticks: u64,
        socket_inodes: &[u64],
        cwd: Option<&Path>,
    ) {
        let dir = proc_root.join(pid.to_string());
        fs::create_dir_all(dir.join("fd")).unwrap();
        fs::write(dir.join("stat"), stat(comm, tty_nr, start_ticks)).unwrap();
        fs::write(
            dir.join("status"),
            format!("Uid:\t{uid}\t{uid}\t{uid}\t{uid}\n"),
        )
        .unwrap();
        for (index, inode) in socket_inodes.iter().enumerate() {
            symlink(
                format!("socket:[{inode}]"),
                dir.join("fd").join((index + 3).to_string()),
            )
            .unwrap();
        }
        if let Some(cwd) = cwd {
            symlink(cwd, dir.join("cwd")).unwrap();
        }
    }

    fn tcp_line(inode: u64) -> String {
        format!("   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000 1000 0 {inode} 1 0000000000000000 100 0 0 10 0")
    }

    #[test]
    fn own_listener_is_matched_and_duplicate_fds_are_deduplicated() {
        let temp = TempDir::new().unwrap();
        let proc_root = temp.path().join("proc");
        let cwd = temp.path().join("project");
        fs::create_dir_all(&cwd).unwrap();
        fs::create_dir_all(&proc_root).unwrap();
        write_process(
            &proc_root,
            123,
            1000,
            "dev server",
            34816,
            200,
            &[44, 44],
            Some(&cwd),
        );

        let report = scan_linux_listeners(&proc_root, &tcp_line(44), "", "", 1000, 1_000, 100);

        assert_eq!(report.listeners.len(), 1);
        let listener = &report.listeners[0];
        assert_eq!(listener.key.pid, 123);
        assert_eq!(listener.key.start_token, "200");
        assert_eq!(listener.key.address, IpAddr::from([127, 0, 0, 1]));
        assert_eq!(listener.key.port, 8080);
        assert_eq!(listener.process_name.as_deref(), Some("dev server"));
        assert_eq!(listener.working_directory.value, Some(cwd));
        assert_eq!(
            listener.working_directory.completeness,
            Completeness::Complete
        );
        assert_eq!(listener.has_controlling_terminal, Some(true));
        assert_eq!(
            listener.started_at.value,
            Some(UNIX_EPOCH + Duration::from_secs(1_002))
        );
    }

    #[test]
    fn other_users_and_unmatched_socket_inodes_are_not_mixed_in() {
        let temp = TempDir::new().unwrap();
        let proc_root = temp.path().join("proc");
        fs::create_dir_all(&proc_root).unwrap();
        write_process(&proc_root, 200, 1001, "other", 0, 200, &[44], None);
        write_process(&proc_root, 201, 1000, "mine", 0, 200, &[45], None);

        let report = scan_linux_listeners(&proc_root, &tcp_line(44), "", "", 1000, 1_000, 100);

        assert!(report.listeners.is_empty());
        assert!(report
            .issues
            .iter()
            .any(|issue| issue.operation == "match socket inode"));
    }

    #[test]
    fn unique_ipv6_interface_address_supplies_scope_id() {
        let temp = TempDir::new().unwrap();
        let proc_root = temp.path().join("proc");
        fs::create_dir_all(&proc_root).unwrap();
        write_process(&proc_root, 123, 1000, "server", 0, 200, &[44], None);
        let tcp6 = "   0: 000080FE000000000000000001000000:1F90 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000 1000 0 44 1 0000000000000000 100 0 0 10 0";
        let if_inet6 = "fe800000000000000000000000000001 02 40 20 80 eth0";

        let report = scan_linux_listeners(&proc_root, "", tcp6, if_inet6, 1000, 1_000, 100);

        assert_eq!(report.listeners.len(), 1);
        assert_eq!(report.listeners[0].key.scope_id, Some(2));
    }

    #[test]
    fn ambiguous_ipv6_interface_address_leaves_scope_unknown() {
        let input = "fe800000000000000000000000000001 02 40 20 80 eth0\nfe800000000000000000000000000001 03 40 20 80 eth1";
        let interfaces = parse_if_inet6(input);
        assert_eq!(scope_id_for("fe80::1".parse().unwrap(), &interfaces), None);
    }

    #[test]
    fn reuseport_sockets_with_same_endpoint_are_reported_once_per_process() {
        let temp = TempDir::new().unwrap();
        let proc_root = temp.path().join("proc");
        fs::create_dir_all(&proc_root).unwrap();
        write_process(&proc_root, 123, 1000, "server", 0, 200, &[44, 45], None);
        let tcp = [tcp_line(44), tcp_line(45)].join("\n");

        let report = scan_linux_listeners(&proc_root, &tcp, "", "", 1000, 1_000, 100);

        assert_eq!(report.listeners.len(), 1);
        assert_eq!(report.listener_count, 1);
        assert_eq!(report.process_count, 1);
    }

    #[test]
    fn missing_cwd_keeps_listener_and_tty_zero_is_detached() {
        let temp = TempDir::new().unwrap();
        let proc_root = temp.path().join("proc");
        fs::create_dir_all(&proc_root).unwrap();
        write_process(&proc_root, 123, 1000, "daemon", 0, 200, &[44], None);

        let report = scan_linux_listeners(&proc_root, &tcp_line(44), "", "", 1000, 1_000, 100);

        assert_eq!(report.listeners.len(), 1);
        assert_eq!(report.listeners[0].working_directory.value, None);
        assert_eq!(
            report.listeners[0].working_directory.completeness,
            Completeness::Partial
        );
        assert_eq!(report.listeners[0].has_controlling_terminal, Some(false));
    }

    #[test]
    fn start_tick_change_during_fd_scan_discards_reused_process() {
        let temp = TempDir::new().unwrap();
        let proc_root = temp.path().join("proc");
        fs::create_dir_all(&proc_root).unwrap();
        write_process(&proc_root, 123, 1000, "server", 0, 200, &[44], None);
        let process_dir = proc_root.join("123");

        let (processes, _) = scan_processes_with_hook(&proc_root, 1000, |pid| {
            assert_eq!(pid, 123);
            fs::write(process_dir.join("stat"), stat("reused", 0, 201)).unwrap();
        });

        assert!(processes.is_empty());
    }

    #[test]
    fn shared_socket_in_multiple_processes_is_kept_for_each_pid() {
        let temp = TempDir::new().unwrap();
        let proc_root = temp.path().join("proc");
        fs::create_dir_all(&proc_root).unwrap();
        write_process(&proc_root, 123, 1000, "parent", 0, 200, &[44], None);
        write_process(&proc_root, 124, 1000, "child", 0, 250, &[44], None);

        let report = scan_linux_listeners(&proc_root, &tcp_line(44), "", "", 1000, 1_000, 100);

        assert_eq!(
            report
                .listeners
                .iter()
                .map(|listener| listener.key.pid)
                .collect::<Vec<_>>(),
            vec![123, 124]
        );
        assert_eq!(report.listener_count, 2);
        assert_eq!(report.process_count, 2);
    }

    #[test]
    fn changed_start_ticks_do_not_pass_identity_check() {
        assert_ne!(
            parse_proc_stat(stat("server", 0, 100).as_bytes())
                .unwrap()
                .start_ticks,
            parse_proc_stat(stat("server", 0, 101).as_bytes())
                .unwrap()
                .start_ticks
        );
    }

    #[test]
    fn invalid_utf8_in_truncated_comm_does_not_drop_process() {
        let temp = TempDir::new().unwrap();
        let proc_root = temp.path().join("proc");
        fs::create_dir_all(&proc_root).unwrap();
        write_process(&proc_root, 123, 1000, "server", 0, 200, &[44], None);
        let mut raw_stat = b"123 (dev-".to_vec();
        raw_stat.push(0xff);
        raw_stat.extend_from_slice(b") S 1 2 3 0 4 5 0 0 0 0 0 0 0 0 0 0 20 0 200 0 0");
        fs::write(proc_root.join("123/stat"), raw_stat).unwrap();

        let report = scan_linux_listeners(&proc_root, &tcp_line(44), "", "", 1000, 1_000, 100);

        assert_eq!(report.listeners.len(), 1);
        assert!(report.listeners[0]
            .process_name
            .as_ref()
            .unwrap()
            .contains(char::REPLACEMENT_CHARACTER));
    }

    #[test]
    fn comm_with_spaces_and_parenthesis_is_parsed() {
        let parsed = parse_proc_stat(stat("dev (server)", 123, 999).as_bytes()).unwrap();
        assert_eq!(parsed.comm, "dev (server)");
        assert_eq!(parsed.tty_nr, 123);
        assert_eq!(parsed.start_ticks, 999);
    }

    #[test]
    fn boot_time_is_parsed() {
        assert_eq!(parse_boot_time("cpu 0\nbtime 12345\n"), Some(12345));
    }
}
