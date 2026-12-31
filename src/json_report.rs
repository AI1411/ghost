use crate::{
    app_runner::scan_plan,
    cli::ScanRequest,
    disk_worker::{spawn_disk_worker, DiskWorkerCompletion, DiskWorkerEvent},
    domain::{ByteCount, IssueDetail, IssueSubject},
    ports_poll::PortsOutcome,
    ports_scan::scan_ports_once,
};
use serde_json::{json, Value};
use std::io::{self, Write};

fn bytes(count: ByteCount) -> Value {
    json!({"bytes":count.lower_bound(),"exact":matches!(count,ByteCount::Exact(_))})
}

fn unix_seconds(time: std::time::SystemTime) -> i64 {
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_secs() as i64,
        Err(error) => {
            let before = error.duration();
            (-i128::from(before.as_secs()) - i128::from(before.subsec_nanos() != 0)) as i64
        }
    }
}

#[test]
fn timestamps_before_epoch_round_down() {
    use std::time::{Duration, UNIX_EPOCH};
    assert_eq!(unix_seconds(UNIX_EPOCH - Duration::from_millis(500)), -1);
    assert_eq!(unix_seconds(UNIX_EPOCH - Duration::from_secs(10)), -10);
}

fn issue(item: &IssueDetail) -> Value {
    let subject = match &item.subject {
        IssueSubject::Path(path) => json!({"path":path.to_string_lossy()}),
        IssueSubject::Process(pid) => json!({"pid":pid}),
        IssueSubject::System(name) => json!({"system":name}),
    };
    json!({"source": format!("{:?}",item.source),"operation":item.operation,"subject":subject,"cause":format!("{:?}",item.cause)})
}

pub fn write(request: ScanRequest, mut output: impl Write) -> io::Result<i32> {
    let plan = scan_plan(request)?;
    let mounts = plan.mount_table.clone();
    let worker = spawn_disk_worker(1, plan, 64);
    let mut artifacts = Vec::new();
    let mut volume = Value::Null;
    let mut sizes = Vec::new();
    let mut issues = Vec::new();
    let completion = loop {
        match worker
            .queue
            .pop()
            .ok_or_else(|| io::Error::other("scan interrupted"))?
        {
            DiskWorkerEvent::Progress { .. } => {}
            DiskWorkerEvent::Volume { usage, .. } => {
                issues.extend(usage.issues);
                volume = json!({"total":bytes(usage.total),"used":bytes(usage.used),"available":bytes(usage.available)});
            }
            DiskWorkerEvent::Artifact { artifact: a, .. } => {
                sizes.push(a.size);
                artifacts.push(json!({
                    "path":a.path.to_string_lossy(), "kind":format!("{:?}",a.kind),
                    "size":bytes(a.size), "shared_files":a.shared_files,
                    "modified_unix":a.latest_modified.value.map(unix_seconds),
                    "modified_complete":a.latest_modified.completeness==crate::domain::Completeness::Complete
                }));
            }
            DiskWorkerEvent::Completed { completion, .. } => break completion,
        }
    };
    worker.join();
    let disk = match completion {
        DiskWorkerCompletion::Success if issues.is_empty() => "success",
        DiskWorkerCompletion::Success => "partial",
        DiskWorkerCompletion::Partial { issues: errors } => {
            issues.extend(errors);
            "partial"
        }
        DiskWorkerCompletion::Failure { issues: errors } => {
            issues.extend(errors);
            "failure"
        }
    };
    let (ports, listeners) = match scan_ports_once(1, mounts.as_ref()) {
        PortsOutcome::Success { listeners } => ("success", listeners),
        PortsOutcome::Partial {
            listeners,
            issues: errors,
        } => {
            issues.extend(errors);
            ("partial", listeners)
        }
        PortsOutcome::Failure { issues: errors } => {
            issues.extend(errors);
            ("failure", vec![])
        }
    };
    let listeners:Vec<_>=listeners.iter().map(|l| json!({
        "address":l.key.address.to_string(),"scope_id":l.key.scope_id,"port":l.key.port,"pid":l.key.pid
    })).collect();
    let total = ByteCount::total(sizes);
    let report = json!({
        "version":1,"disk_status":disk,"ports_status":ports,
        "volume":volume,"total":bytes(if disk=="success"{total}else if artifacts.is_empty(){ByteCount::Unknown}else{total+ByteCount::Unknown}),
        "artifacts":artifacts,"listeners":listeners,"issues":issues.iter().map(issue).collect::<Vec<_>>()
    });
    serde_json::to_writer(&mut output, &report)?;
    writeln!(output)?;
    output.flush()?;
    Ok(match (disk, ports) {
        ("success", "success") => 0,
        ("failure", _) | (_, "failure") => 1,
        _ => 3,
    })
}
