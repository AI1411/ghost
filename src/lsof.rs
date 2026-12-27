use std::{
    collections::BTreeMap,
    ffi::OsStr,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    os::unix::ffi::OsStrExt,
    path::PathBuf,
};

use crate::domain::AddressFamily;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LsofListener {
    pub pid: u32,
    pub command: Option<String>,
    pub owner_uid: Option<u32>,
    pub fd: String,
    pub address_family: AddressFamily,
    pub address: IpAddr,
    pub scope: Option<String>,
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LsofParseIssue {
    pub record_index: usize,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LsofParseReport {
    pub listeners: Vec<LsofListener>,
    pub working_directories: BTreeMap<u32, PathBuf>,
    pub issues: Vec<LsofParseIssue>,
}

#[derive(Debug)]
struct ProcessRecord {
    pid: u32,
    command: Option<String>,
    uid: Option<u32>,
    files: Vec<FileRecord>,
}

#[derive(Debug)]
struct FileRecord {
    record_index: usize,
    fd: String,
    file_type: Option<String>,
    name: Option<Vec<u8>>,
}

pub fn parse_lsof_nul(input: &[u8]) -> LsofParseReport {
    let mut processes: Vec<ProcessRecord> = Vec::new();
    let mut issues = Vec::new();
    let mut orphan_file_active = false;

    for (record_index, raw_record) in input.split(|byte| *byte == 0).enumerate() {
        let record = raw_record.strip_prefix(b"\n").unwrap_or(raw_record);
        if record.is_empty() {
            continue;
        }
        let field = record[0];
        let value = &record[1..];
        match field {
            b'p' => {
                let text = String::from_utf8_lossy(value);
                match text.parse::<u32>() {
                    Ok(pid) => {
                        orphan_file_active = false;
                        processes.push(ProcessRecord {
                            pid,
                            command: None,
                            uid: None,
                            files: Vec::new(),
                        });
                    }
                    Err(_) => {
                        issues.push(issue(record_index, format!("invalid process id '{text}'")))
                    }
                }
            }
            b'c' => {
                if let Some(process) = processes.last_mut() {
                    match unescape_lsof_bytes(value) {
                        Ok(command) => {
                            process.command = Some(String::from_utf8_lossy(&command).into_owned());
                        }
                        Err(reason) => issues.push(issue(record_index, reason)),
                    }
                } else {
                    issues.push(issue(
                        record_index,
                        "command field before process".to_string(),
                    ));
                }
            }
            b'u' => {
                if let Some(process) = processes.last_mut() {
                    let text = String::from_utf8_lossy(value);
                    match text.parse::<u32>() {
                        Ok(uid) => process.uid = Some(uid),
                        Err(_) => {
                            issues.push(issue(record_index, format!("invalid user id '{text}'")))
                        }
                    }
                } else {
                    issues.push(issue(record_index, "uid field before process".to_string()));
                }
            }
            b'f' => {
                if let Some(process) = processes.last_mut() {
                    orphan_file_active = false;
                    process.files.push(FileRecord {
                        record_index,
                        fd: String::from_utf8_lossy(value).into_owned(),
                        file_type: None,
                        name: None,
                    });
                } else {
                    orphan_file_active = true;
                    issues.push(issue(record_index, "file field before process".to_string()));
                }
            }
            b't' => {
                if orphan_file_active {
                    continue;
                }
                if let Some(file) = processes
                    .last_mut()
                    .and_then(|process| process.files.last_mut())
                {
                    file.file_type = Some(String::from_utf8_lossy(value).into_owned());
                } else {
                    issues.push(issue(record_index, "type field before file".to_string()));
                }
            }
            b'n' => {
                if orphan_file_active {
                    continue;
                }
                if let Some(file) = processes
                    .last_mut()
                    .and_then(|process| process.files.last_mut())
                {
                    match unescape_lsof_bytes(value) {
                        Ok(name) => file.name = Some(name),
                        Err(reason) => issues.push(issue(record_index, reason)),
                    }
                } else {
                    issues.push(issue(record_index, "name field before file".to_string()));
                }
            }
            _ => {}
        }
    }

    let mut listeners = Vec::new();
    let mut working_directories = BTreeMap::new();
    for process in &processes {
        for file in &process.files {
            if file.fd == "cwd" {
                if let Some(name) = &file.name {
                    working_directories.insert(
                        process.pid,
                        PathBuf::from(OsStr::from_bytes(name).to_os_string()),
                    );
                }
                continue;
            }

            let Some(file_type) = file.file_type.as_deref() else {
                continue;
            };
            let address_family = match file_type {
                "IPv4" => AddressFamily::Ipv4,
                "IPv6" => AddressFamily::Ipv6,
                _ => continue,
            };
            let Some(name) = &file.name else {
                issues.push(issue(
                    0,
                    format!("pid {} fd {} has no address", process.pid, file.fd),
                ));
                continue;
            };
            match parse_endpoint(name, address_family) {
                Ok((address, scope, port)) => listeners.push(LsofListener {
                    pid: process.pid,
                    command: process.command.clone(),
                    owner_uid: process.uid,
                    fd: file.fd.clone(),
                    address_family,
                    address,
                    scope,
                    port,
                }),
                Err(reason) => issues.push(issue(
                    file.record_index,
                    format!("pid {} fd {}: {reason}", process.pid, file.fd),
                )),
            }
        }
    }

    LsofParseReport {
        listeners,
        working_directories,
        issues,
    }
}

fn unescape_lsof_bytes(input: &[u8]) -> Result<Vec<u8>, String> {
    let mut output = Vec::with_capacity(input.len());
    let mut index = 0;
    while index < input.len() {
        match input[index] {
            b'\\' => {
                index += 1;
                let Some(escaped) = input.get(index) else {
                    return Err("name ends after a backslash escape".to_string());
                };
                let byte = match escaped {
                    b'b' => 0x08,
                    b'f' => 0x0c,
                    b'r' => b'\r',
                    b'n' => b'\n',
                    b't' => b'\t',
                    b'\\' => b'\\',
                    b'x' => {
                        let hex = input
                            .get(index + 1..index + 3)
                            .ok_or_else(|| "short hexadecimal escape in name".to_string())?;
                        let text = std::str::from_utf8(hex)
                            .map_err(|_| "invalid hexadecimal escape in name".to_string())?;
                        index += 2;
                        u8::from_str_radix(text, 16)
                            .map_err(|_| format!("invalid hexadecimal escape '\\x{text}'"))?
                    }
                    other => {
                        return Err(format!(
                            "unknown backslash escape '\\{}' in name",
                            char::from(*other)
                        ));
                    }
                };
                output.push(byte);
            }
            b'^' => {
                index += 1;
                let Some(control) = input.get(index) else {
                    output.push(b'^');
                    break;
                };
                if (b'@'..=b'_').contains(control) {
                    output.push(control ^ 0x40);
                } else {
                    output.push(b'^');
                    output.push(*control);
                }
            }
            byte => output.push(byte),
        }
        index += 1;
    }
    Ok(output)
}

fn parse_endpoint(
    input: &[u8],
    address_family: AddressFamily,
) -> Result<(IpAddr, Option<String>, u16), String> {
    let text = std::str::from_utf8(input).map_err(|_| "address is not UTF-8".to_string())?;
    if text.contains("->") {
        return Err("connected endpoint is not a listener".to_string());
    }
    let (address_text, port_text) = if let Some(rest) = text.strip_prefix('[') {
        let end = rest
            .find(']')
            .ok_or_else(|| "IPv6 endpoint is missing ']'".to_string())?;
        let address = &rest[..end];
        let port = rest[end + 1..]
            .strip_prefix(':')
            .ok_or_else(|| "IPv6 endpoint is missing a port".to_string())?;
        (address, port)
    } else {
        text.rsplit_once(':')
            .ok_or_else(|| "endpoint is missing a port".to_string())?
    };
    let port = port_text
        .parse::<u16>()
        .map_err(|_| format!("invalid port '{port_text}'"))?;

    let (address_part, mut scope) = match address_text.split_once('%') {
        Some((address, scope)) if !scope.is_empty() => (address, Some(scope.to_string())),
        Some((address, _)) => (address, None),
        None => (address_text, None),
    };
    let address = if address_part == "*" {
        match address_family {
            AddressFamily::Ipv4 => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            AddressFamily::Ipv6 => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
        }
    } else {
        let parsed: IpAddr = address_part
            .parse()
            .map_err(|_| format!("invalid address '{address_part}'"))?;
        match (address_family, parsed) {
            (AddressFamily::Ipv4, IpAddr::V4(_)) | (AddressFamily::Ipv6, IpAddr::V6(_)) => parsed,
            (AddressFamily::Ipv6, IpAddr::V4(ipv4)) => IpAddr::V6(ipv4.to_ipv6_mapped()),
            (AddressFamily::Ipv4, IpAddr::V6(_)) => {
                return Err(format!("address family mismatch for '{address_part}'"));
            }
        }
    };
    let address = match address {
        IpAddr::V6(ipv6) => {
            let mut segments = ipv6.segments();
            if segments[0] & 0xffc0 == 0xfe80 && segments[1] != 0 {
                if scope.is_none() {
                    scope = Some(segments[1].to_string());
                }
                segments[1] = 0;
                IpAddr::V6(Ipv6Addr::from(segments))
            } else {
                address
            }
        }
        IpAddr::V4(_) => address,
    };
    Ok((address, scope, port))
}

fn issue(record_index: usize, reason: String) -> LsofParseIssue {
    LsofParseIssue {
        record_index,
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: u32, command: &str, uid: u32) -> Vec<u8> {
        format!("p{pid}\0c{command}\0u{uid}\0\n").into_bytes()
    }

    #[test]
    fn ipv4_ipv6_wildcard_and_multiple_listeners_are_parsed() {
        let mut input = process(100, "dev server", 501);
        input.extend_from_slice(b"f3\0tIPv4\0n127.0.0.1:8080\0\n");
        input.extend_from_slice(b"f4\0tIPv6\0n[::1]:8080\0\n");
        input.extend_from_slice(b"f5\0tIPv4\0n*:80\0\n");
        input.extend_from_slice(b"f6\0tIPv6\0n*:81\0\n");

        let report = parse_lsof_nul(&input);

        assert!(report.issues.is_empty());
        assert_eq!(report.listeners.len(), 4);
        assert_eq!(report.listeners[0].address, IpAddr::from([127, 0, 0, 1]));
        assert_eq!(
            report.listeners[1].address,
            "::1".parse::<IpAddr>().unwrap()
        );
        assert_eq!(report.listeners[2].address, IpAddr::from([0, 0, 0, 0]));
        assert_eq!(report.listeners[3].address, "::".parse::<IpAddr>().unwrap());
        assert_eq!(report.listeners[0].pid, 100);
        assert_eq!(report.listeners[0].command.as_deref(), Some("dev server"));
        assert_eq!(report.listeners[0].owner_uid, Some(501));
    }

    #[test]
    fn cwd_with_spaces_and_newline_uses_nul_boundaries() {
        let mut input = process(100, "server", 501);
        input.extend_from_slice(
            b"fcwd\0tDIR\0n/tmp/project with space\\nnext\\x20line\\\\slash\0\n",
        );
        input.extend_from_slice(b"f3\0tIPv6\0n[fe80::1%en0]:8080\0\n");

        let report = parse_lsof_nul(&input);

        assert!(report.issues.is_empty());
        assert_eq!(
            report.working_directories.get(&100),
            Some(&PathBuf::from("/tmp/project with space\nnext line\\slash"))
        );
        assert_eq!(report.listeners.len(), 1);
        assert_eq!(
            report.listeners[0].address,
            "fe80::1".parse::<IpAddr>().unwrap()
        );
        assert_eq!(report.listeners[0].scope.as_deref(), Some("en0"));
    }

    #[test]
    fn malformed_records_are_separated_and_valid_rows_survive() {
        let mut input = b"f3\0tIPv4\0n127.0.0.1:8080\0\n".to_vec();
        input.extend_from_slice(&process(100, "server", 501));
        input.extend_from_slice(b"f3\0tIPv4\0n127.0.0.1:not-a-port\0\n");
        input.extend_from_slice(b"f4\0tIPv4\0n127.0.0.1:8081\0\n");

        let report = parse_lsof_nul(&input);

        assert_eq!(report.listeners.len(), 1);
        assert_eq!(report.listeners[0].port, 8081);
        assert_eq!(report.issues.len(), 2);
    }

    #[test]
    fn missing_cwd_leaves_no_entry() {
        let mut input = process(100, "server", 501);
        input.extend_from_slice(b"f3\0tIPv4\0n127.0.0.1:8080\0\n");

        let report = parse_lsof_nul(&input);

        assert!(!report.working_directories.contains_key(&100));
    }

    #[test]
    fn embedded_linklocal_scope_is_split_from_address() {
        let mut input = process(100, "server", 501);
        input.extend_from_slice(b"f3\0tIPv6\0n[fe80:1::1]:45680\0\n");

        let report = parse_lsof_nul(&input);

        assert!(report.issues.is_empty());
        assert_eq!(report.listeners.len(), 1);
        assert_eq!(
            report.listeners[0].address,
            "fe80::1".parse::<IpAddr>().unwrap()
        );
        assert_eq!(report.listeners[0].scope.as_deref(), Some("1"));
    }

    #[test]
    fn ipv4_address_on_ipv6_socket_becomes_ipv4_mapped() {
        let mut input = process(100, "server", 501);
        input.extend_from_slice(b"f3\0tIPv6\0n127.0.0.1:8080\0\n");

        let report = parse_lsof_nul(&input);

        assert!(report.issues.is_empty());
        assert_eq!(report.listeners.len(), 1);
        assert_eq!(
            report.listeners[0].address,
            "::ffff:127.0.0.1".parse::<IpAddr>().unwrap()
        );
        assert_eq!(report.listeners[0].address_family, AddressFamily::Ipv6);
    }

    #[test]
    fn family_mismatch_is_an_issue() {
        let mut input = process(100, "server", 501);
        input.extend_from_slice(b"f3\0tIPv4\0n[::1]:8080\0\n");

        let report = parse_lsof_nul(&input);

        assert!(report.listeners.is_empty());
        assert_eq!(report.issues.len(), 1);
    }
}
