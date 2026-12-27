use std::{
    collections::{BTreeMap, HashSet},
    io::{self, Read},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use crate::{
    domain::{
        EndpointKey, IssueCause, IssueDetail, IssueSource, IssueSubject, Listener, Measurement,
    },
    listeners::{deduplicate_listeners, temporary_start_token},
    lsof::parse_lsof_nul,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub status_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandErrorKind {
    NotExecutable,
    PermissionDenied,
    SpawnFailed,
    Timeout,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandError {
    pub kind: CommandErrorKind,
    pub message: String,
}

pub trait CommandRunner {
    fn run(
        &mut self,
        program: &str,
        args: &[String],
        timeout: Duration,
    ) -> Result<CommandOutput, CommandError>;
}

#[derive(Debug, Default)]
pub struct SystemCommandRunner;

impl CommandRunner for SystemCommandRunner {
    fn run(
        &mut self,
        program: &str,
        args: &[String],
        timeout: Duration,
    ) -> Result<CommandOutput, CommandError> {
        let mut command = Command::new(program);
        command
            .args(args)
            .env("LC_ALL", "C")
            .env("TZ", "UTC")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|error| CommandError {
            kind: match error.kind() {
                io::ErrorKind::NotFound => CommandErrorKind::NotExecutable,
                io::ErrorKind::PermissionDenied => CommandErrorKind::PermissionDenied,
                _ => CommandErrorKind::SpawnFailed,
            },
            message: format!("cannot spawn {program}: {error}"),
        })?;

        let mut stdout = child.stdout.take().expect("stdout pipe");
        let mut stderr = child.stderr.take().expect("stderr pipe");
        let stdout_reader = thread::spawn(move || {
            let mut output = Vec::new();
            let _ = stdout.read_to_end(&mut output);
            output
        });
        let stderr_reader = thread::spawn(move || {
            let mut output = Vec::new();
            let _ = stderr.read_to_end(&mut output);
            output
        });

        let started = Instant::now();
        loop {
            if let Some(status) = child.try_wait().map_err(|error| CommandError {
                kind: CommandErrorKind::SpawnFailed,
                message: format!("cannot wait for {program}: {error}"),
            })? {
                let stdout = stdout_reader.join().unwrap_or_default();
                let stderr = stderr_reader.join().unwrap_or_default();
                return Ok(CommandOutput {
                    status_code: status.code(),
                    stdout,
                    stderr,
                });
            }
            if started.elapsed() >= timeout {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_reader.join();
                let _ = stderr_reader.join();
                return Err(CommandError {
                    kind: CommandErrorKind::Timeout,
                    message: format!("{program} timed out after {} ms", timeout.as_millis()),
                });
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandFailureKind {
    NotExecutable,
    PermissionDenied,
    Timeout,
    ExitFailure,
    InvalidOutput,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacPortsFailure {
    pub operation: &'static str,
    pub kind: CommandFailureKind,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacPortsReport {
    pub listeners: Vec<Listener>,
    pub process_count: usize,
    pub listener_count: usize,
    pub issues: Vec<IssueDetail>,
    pub failures: Vec<MacPortsFailure>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MacPortsScan {
    Empty,
    Report(MacPortsReport),
    Failure(MacPortsFailure),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PsProcess {
    pid: u32,
    uid: u32,
    started_at: SystemTime,
    start_token: String,
    tty: String,
    command: String,
}

pub fn scan_macos_listeners(
    runner: &mut impl CommandRunner,
    effective_uid: u32,
    scan_sequence: u64,
    timeout: Duration,
) -> MacPortsScan {
    let uid = effective_uid.to_string();
    let listener_args = vec![
        "-nP".to_string(),
        "-a".to_string(),
        format!("-u{uid}"),
        "-iTCP".to_string(),
        "-sTCP:LISTEN".to_string(),
        "-F".to_string(),
        "pcunft0".to_string(),
    ];
    let listener_output = match runner.run("lsof", &listener_args, timeout) {
        Ok(output) => output,
        Err(error) => {
            return MacPortsScan::Failure(failure_from_error("run lsof listeners", error));
        }
    };
    if listener_output.status_code == Some(1)
        && listener_output.stdout.is_empty()
        && listener_output.stderr.is_empty()
    {
        return MacPortsScan::Empty;
    }
    if listener_output.status_code != Some(0) {
        return MacPortsScan::Failure(failure_from_exit("run lsof listeners", &listener_output));
    }

    let parsed = parse_lsof_nul(&listener_output.stdout);
    if parsed.listeners.is_empty() && parsed.issues.is_empty() {
        return MacPortsScan::Empty;
    }

    let mut issues: Vec<IssueDetail> = parsed
        .issues
        .iter()
        .map(|parse_issue| {
            system_issue(
                "parse lsof listeners",
                IssueCause::InvalidData,
                parse_issue.reason.clone(),
            )
        })
        .collect();
    let mut failures = Vec::new();

    let cwd_args = vec![
        "-nP".to_string(),
        "-a".to_string(),
        format!("-u{uid}"),
        "-d".to_string(),
        "cwd".to_string(),
        "-F".to_string(),
        "pcunft0".to_string(),
    ];
    let mut working_directories = BTreeMap::new();
    match runner.run("lsof", &cwd_args, timeout) {
        Ok(output) if output.status_code == Some(0) => {
            let parsed_cwd = parse_lsof_nul(&output.stdout);
            working_directories = parsed_cwd.working_directories;
            issues.extend(parsed_cwd.issues.iter().map(|parse_issue| {
                system_issue(
                    "parse lsof cwd",
                    IssueCause::InvalidData,
                    parse_issue.reason.clone(),
                )
            }));
        }
        Ok(output)
            if output.status_code == Some(1)
                && output.stdout.is_empty()
                && output.stderr.is_empty() => {}
        Ok(output) => failures.push(failure_from_exit("run lsof cwd", &output)),
        Err(error) => failures.push(failure_from_error("run lsof cwd", error)),
    }

    let pids: HashSet<u32> = parsed
        .listeners
        .iter()
        .map(|listener| listener.pid)
        .collect();
    let pid_list = pids
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let ps_args = vec![
        "-o".to_string(),
        "pid=,uid=,lstart=,tty=,comm=".to_string(),
        "-p".to_string(),
        pid_list,
    ];
    let mut ps_processes = BTreeMap::new();
    match runner.run("ps", &ps_args, timeout) {
        Ok(output) if output.status_code == Some(0) => {
            for (index, line) in String::from_utf8_lossy(&output.stdout).lines().enumerate() {
                if line.trim().is_empty() {
                    continue;
                }
                match parse_ps_line(line) {
                    Ok(process) => {
                        ps_processes.insert(process.pid, process);
                    }
                    Err(reason) => issues.push(system_issue(
                        "parse ps",
                        IssueCause::InvalidData,
                        format!("line {}: {reason}", index + 1),
                    )),
                }
            }
        }
        Ok(output)
            if output.status_code == Some(1)
                && output.stdout.is_empty()
                && output.stderr.is_empty() => {}
        Ok(output) => failures.push(failure_from_exit("run ps", &output)),
        Err(error) => failures.push(failure_from_error("run ps", error)),
    }

    let mut listeners = Vec::new();
    for listener in parsed.listeners {
        let ps = ps_processes
            .get(&listener.pid)
            .filter(|process| process.uid == effective_uid);
        let (start_token, started_at, process_name, has_terminal) = if let Some(process) = ps {
            (
                process.start_token.clone(),
                Measurement::complete(process.started_at),
                Some(process.command.clone()),
                Some(process.tty != "??"),
            )
        } else {
            (
                temporary_start_token(scan_sequence, listener.pid),
                Measurement::unknown(),
                listener.command.clone(),
                None,
            )
        };
        let working_directory = working_directories
            .get(&listener.pid)
            .cloned()
            .map(Measurement::complete)
            .unwrap_or_else(Measurement::unknown);
        if listener.owner_uid != Some(effective_uid) {
            issues.push(process_issue(
                listener.pid,
                "verify listener owner",
                IssueCause::InvalidData,
                "lsof returned a listener for a different uid".to_string(),
            ));
            continue;
        }
        listeners.push(Listener {
            key: EndpointKey {
                pid: listener.pid,
                start_token,
                address_family: listener.address_family,
                address: listener.address,
                scope_id: listener.scope.as_deref().and_then(scope_to_index),
                port: listener.port,
            },
            owner_uid: listener.owner_uid,
            process_name,
            working_directory,
            project_boundary: None,
            started_at,
            has_controlling_terminal: has_terminal,
        });
    }

    let inventory = deduplicate_listeners(listeners);

    MacPortsScan::Report(MacPortsReport {
        listeners: inventory.listeners,
        process_count: inventory.process_count,
        listener_count: inventory.listener_count,
        issues,
        failures,
    })
}

fn parse_ps_line(line: &str) -> Result<PsProcess, String> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    if fields.len() < 9 {
        return Err("too few fields".to_string());
    }
    let pid = fields[0]
        .parse()
        .map_err(|_| format!("invalid pid '{}'", fields[0]))?;
    let uid = fields[1]
        .parse()
        .map_err(|_| format!("invalid uid '{}'", fields[1]))?;
    let month = month_number(fields[3]).ok_or_else(|| format!("invalid month '{}'", fields[3]))?;
    let day = fields[4]
        .parse()
        .map_err(|_| format!("invalid day '{}'", fields[4]))?;
    let time_fields: Vec<&str> = fields[5].split(':').collect();
    if time_fields.len() != 3 {
        return Err(format!("invalid time '{}'", fields[5]));
    }
    let hour = time_fields[0]
        .parse()
        .map_err(|_| format!("invalid hour '{}'", fields[5]))?;
    let minute = time_fields[1]
        .parse()
        .map_err(|_| format!("invalid minute '{}'", fields[5]))?;
    let second = time_fields[2]
        .parse()
        .map_err(|_| format!("invalid second '{}'", fields[5]))?;
    let year = fields[6]
        .parse()
        .map_err(|_| format!("invalid year '{}'", fields[6]))?;
    let unix_seconds = unix_time_seconds(year, month, day, hour, minute, second)
        .ok_or_else(|| "date is out of range".to_string())?;
    let tty = fields[7].to_string();
    let command = fields[8..].join(" ");
    Ok(PsProcess {
        pid,
        uid,
        started_at: UNIX_EPOCH + Duration::from_secs(unix_seconds),
        start_token: unix_seconds.to_string(),
        tty,
        command,
    })
}

fn month_number(month: &str) -> Option<i64> {
    Some(match month {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    })
}

fn unix_time_seconds(
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
) -> Option<u64> {
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let days = days_from_civil(year, month as u32, day as u32)?;
    let seconds = days
        .checked_mul(86_400)?
        .checked_add(hour * 3_600 + minute * 60 + second)?;
    u64::try_from(seconds).ok()
}

fn days_from_civil(year: i64, month: u32, day: u32) -> Option<i64> {
    let adjusted_year = year - i64::from(month <= 2);
    let era = if adjusted_year >= 0 {
        adjusted_year
    } else {
        adjusted_year - 399
    } / 400;
    let year_of_era = adjusted_year - era * 400;
    let shifted_month = i64::from(month) + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era.checked_mul(146_097)?.checked_add(day_of_era - 719_468)
}

fn scope_to_index(scope: &str) -> Option<u32> {
    if let Ok(index) = scope.parse() {
        return Some(index);
    }
    let name = std::ffi::CString::new(scope).ok()?;
    let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
    (index != 0).then_some(index)
}

fn failure_from_error(operation: &'static str, error: CommandError) -> MacPortsFailure {
    MacPortsFailure {
        operation,
        kind: match error.kind {
            CommandErrorKind::NotExecutable => CommandFailureKind::NotExecutable,
            CommandErrorKind::PermissionDenied => CommandFailureKind::PermissionDenied,
            CommandErrorKind::SpawnFailed => CommandFailureKind::ExitFailure,
            CommandErrorKind::Timeout => CommandFailureKind::Timeout,
        },
        message: error.message,
    }
}

fn failure_from_exit(operation: &'static str, output: &CommandOutput) -> MacPortsFailure {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let lower = stderr.to_ascii_lowercase();
    let kind = if lower.contains("permission denied") || lower.contains("not permitted") {
        CommandFailureKind::PermissionDenied
    } else {
        CommandFailureKind::ExitFailure
    };
    MacPortsFailure {
        operation,
        kind,
        message: if stderr.is_empty() {
            format!("exit status {:?}", output.status_code)
        } else {
            stderr
        },
    }
}

fn system_issue(operation: &str, cause: IssueCause, impact: String) -> IssueDetail {
    IssueDetail {
        source: IssueSource::Ports,
        operation: operation.to_string(),
        subject: IssueSubject::System("macos-commands"),
        cause,
        impact,
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeRunner {
        outputs: Vec<Result<CommandOutput, CommandError>>,
        commands: Vec<(String, Vec<String>)>,
    }

    impl FakeRunner {
        fn new(outputs: Vec<Result<CommandOutput, CommandError>>) -> Self {
            Self {
                outputs,
                commands: Vec::new(),
            }
        }
    }

    impl CommandRunner for FakeRunner {
        fn run(
            &mut self,
            program: &str,
            args: &[String],
            _timeout: Duration,
        ) -> Result<CommandOutput, CommandError> {
            self.commands.push((program.to_string(), args.to_vec()));
            self.outputs.remove(0)
        }
    }

    fn output(code: i32, stdout: Vec<u8>, stderr: &[u8]) -> Result<CommandOutput, CommandError> {
        Ok(CommandOutput {
            status_code: Some(code),
            stdout,
            stderr: stderr.to_vec(),
        })
    }

    fn listener_lsof() -> Vec<u8> {
        let mut output = b"p100\0cserver\0u501\0\nf3\0tIPv4\0n127.0.0.1:8080\0\n".to_vec();
        output.extend_from_slice(b"f4\0tIPv6\0n[::1]:8081\0\n");
        output.extend_from_slice(b"f5\0tIPv4\0n127.0.0.1:8080\0\n");
        output
    }

    fn ps_line() -> &'static str {
        "100 501 Sat Dec 27 06:00:00 2026 ttys001 /tmp/server with spaces\n"
    }

    #[test]
    fn listeners_cwd_and_ps_are_combined_without_process_arguments() {
        let cwd_lsof = b"p100\0cserver\0u501\0\nfcwd\0tDIR\0n/tmp/project\\x20name\0\n".to_vec();
        let mut runner = FakeRunner::new(vec![
            output(0, listener_lsof(), b""),
            output(0, cwd_lsof, b""),
            output(0, ps_line().as_bytes().to_vec(), b""),
        ]);

        let scan = scan_macos_listeners(&mut runner, 501, 9, Duration::from_secs(1));

        let MacPortsScan::Report(report) = scan else {
            panic!("expected report");
        };
        assert_eq!(report.listeners.len(), 2);
        assert_eq!(report.listener_count, 2);
        assert_eq!(report.process_count, 1);
        let first = &report.listeners[0];
        assert_eq!(first.key.start_token, "1798351200");
        assert_eq!(first.owner_uid, Some(501));
        assert_eq!(
            first.process_name.as_deref(),
            Some("/tmp/server with spaces")
        );
        assert_eq!(
            first.working_directory.value,
            Some(std::path::PathBuf::from("/tmp/project name"))
        );
        assert_eq!(first.has_controlling_terminal, Some(true));
        assert!(report.failures.is_empty());
        assert_eq!(runner.commands[0].0, "lsof");
        assert!(runner.commands[0].1.contains(&"-iTCP".to_string()));
        assert!(runner.commands[2].1[1].contains("comm="));
    }

    #[test]
    fn missing_or_mismatched_ps_row_is_not_combined() {
        let ps = "100 502 Sat Dec 27 06:00:00 2026 ?? other\n";
        let mut runner = FakeRunner::new(vec![
            output(0, listener_lsof(), b""),
            output(1, Vec::new(), b""),
            output(0, ps.as_bytes().to_vec(), b""),
        ]);

        let scan = scan_macos_listeners(&mut runner, 501, 9, Duration::from_secs(1));

        let MacPortsScan::Report(report) = scan else {
            panic!("expected report");
        };
        assert_eq!(report.listeners.len(), 2);
        assert!(report.listeners[0]
            .key
            .start_token
            .starts_with("ghost-temporary-start:9:100"));
        assert_eq!(report.listeners[0].started_at.value, None);
        assert_eq!(report.listeners[0].process_name.as_deref(), Some("server"));
    }

    #[test]
    fn empty_lsof_result_is_distinguished_from_failure() {
        let mut empty_runner = FakeRunner::new(vec![output(1, Vec::new(), b"")]);
        assert_eq!(
            scan_macos_listeners(&mut empty_runner, 501, 1, Duration::from_secs(1)),
            MacPortsScan::Empty
        );

        let mut error_runner = FakeRunner::new(vec![output(1, Vec::new(), b"permission denied")]);
        let scan = scan_macos_listeners(&mut error_runner, 501, 1, Duration::from_secs(1));
        let MacPortsScan::Failure(failure) = scan else {
            panic!("expected failure");
        };
        assert_eq!(failure.kind, CommandFailureKind::PermissionDenied);
    }

    #[test]
    fn timeout_is_distinguished() {
        let mut runner = FakeRunner::new(vec![Err(CommandError {
            kind: CommandErrorKind::Timeout,
            message: "timed out".to_string(),
        })]);
        let scan = scan_macos_listeners(&mut runner, 501, 1, Duration::from_secs(1));
        let MacPortsScan::Failure(failure) = scan else {
            panic!("expected failure");
        };
        assert_eq!(failure.kind, CommandFailureKind::Timeout);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_local_listener_matches_real_lsof_and_ps() {
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        let mut runner = SystemCommandRunner;
        let effective_uid = unsafe { libc::geteuid() };

        let scan = scan_macos_listeners(&mut runner, effective_uid, 1, Duration::from_secs(4));

        let MacPortsScan::Report(report) = scan else {
            panic!("expected report");
        };
        let listener = report
            .listeners
            .iter()
            .find(|listener| listener.key.pid == std::process::id() && listener.key.port == port)
            .expect("test listener should be present");
        assert_eq!(listener.owner_uid, Some(effective_uid));
        assert!(listener.started_at.value.is_some());
        drop(socket);
    }

    #[test]
    fn ps_line_is_parsed_as_utc_with_fixed_locale() {
        let process = parse_ps_line(ps_line()).unwrap();
        assert_eq!(process.pid, 100);
        assert_eq!(process.uid, 501);
        assert_eq!(process.start_token, "1798351200");
        assert_eq!(process.tty, "ttys001");
        assert_eq!(process.command, "/tmp/server with spaces");
    }
}
