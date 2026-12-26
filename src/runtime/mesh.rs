//! Network coordination stays outside the serialized store execution thread.
use super::*;

pub(super) async fn run(
    job: Job,
    store: crate::mesh::store::Handle,
    transport: mesh_driver::Driver,
) -> (Job, Result<Reply>) {
    use crate::{diagnostics::sync, mesh::pairing::Command};
    if !job.caller.diagnostics.sync
        || !matches!(
            &job.operation,
            Operation::Mesh(
                Command::Sync
                    | Command::Pair {
                        initial_sync: true,
                        ..
                    }
            )
        )
    {
        return run_inner(job, store, transport).await;
    }
    let timings = sync::Timings::default();
    let start = std::time::Instant::now();
    let (job, result) = sync::scope(Some(timings.clone()), run_inner(job, store, transport)).await;
    let line = timings.line(start.elapsed());
    let result = match result {
        Ok(mut reply) => {
            reply.warnings.push(line);
            Ok(reply)
        }
        Err(err) => {
            let mut error = crate::error::ApplicationError::new(err, true);
            error.diagnostics.push(line);
            Err(error.into())
        }
    };
    (job, result)
}
async fn run_inner(
    mut job: Job,
    store: crate::mesh::store::Handle,
    transport: mesh_driver::Driver,
) -> (Job, Result<Reply>) {
    let Operation::Mesh(command) = std::mem::replace(&mut job.operation, Operation::Check) else {
        return (job, Err(Error::Invalid("expected mesh operation".into())));
    };
    if let Err(error) = command.validate() {
        return (
            job,
            Err(crate::error::ApplicationError::new(error, false).into()),
        );
    }
    let mutating = command.mutates();
    let record_job = matches!(command, crate::mesh::pairing::Command::Sync);
    let first_sync = matches!(
        command,
        crate::mesh::pairing::Command::Pair {
            initial_sync: true,
            ..
        }
    );
    let suspending = matches!(
        command,
        crate::mesh::pairing::Command::Reset | crate::mesh::pairing::Command::Leave
    );
    let mut control = if mutating && !record_job {
        Some(transport.control().await)
    } else {
        None
    };
    if job.reply.is_closed() {
        return (
            job,
            Err(Error::Invalid(
                "mesh command cancelled before execution".into(),
            )),
        );
    }
    let mut cancellation = transport.cancellation();
    let _work = if !suspending && mutating {
        match transport.begin_work() {
            Ok(work) => Some(work),
            Err(error) => {
                return (
                    job,
                    Err(crate::error::ApplicationError::new(error, false).into()),
                );
            }
        }
    } else {
        None
    };
    let progress = job.progress.clone();
    let mut syncing = record_job;
    let work = async {
        let mut output = execute(&store, &transport, command, &progress).await?;
        if first_sync
            && let crate::mesh::pairing::Output::Changed {
                operation: crate::mesh::pairing::Change::Paired,
                status,
                initial_sync,
                initial_sync_error,
            } = &mut output
        {
            drop(control.take());
            syncing = true;
            let _ = progress.try_send(crate::mesh::status::Progress::Admitted(status.clone()));
            match synchronize(&store, &transport, &progress).await {
                Ok(report) => *initial_sync = Some(Box::new(report)),
                Err(error) => {
                    *initial_sync_error =
                        Some(Box::new(crate::error::ApplicationError::new(error, true)))
                }
            }
        }
        Ok(output)
    };
    let (result, cancelled) = tokio::select! {
        result = work => (result, false),
        _ = job.reply.closed(), if !suspending => (Err(Error::Invalid("mesh command cancelled; an issued membership change may already have committed".into())), true),
        _ = cancellation.changed(), if !suspending => (Err(Error::Invalid("mesh command cancelled for transport shutdown or identity change".into())), true),
    };
    let result = if cancelled && syncing {
        use crate::mesh::store::ControlStore;
        match store.step(crate::mesh::store::Step::Finish(None)).await {
            Ok(_) => result,
            Err(error) => Err(error),
        }
    } else {
        result
    };
    if suspending {
        transport.release_gate();
    }
    let result = result
        .map(|output| Reply::from(Value::Mesh(output)))
        .map_err(|error| crate::error::ApplicationError::new(error, mutating).into());
    (job, result)
}

async fn names(
    store: &crate::mesh::store::Handle,
    transport: &mesh_driver::Driver,
) -> crate::mesh::names::Names {
    use crate::mesh::store::{ControlStore, Step, Value};
    let mut names = match store.step(Step::Names).await {
        Ok(Value::Names(names)) => names,
        _ => Default::default(),
    };
    transport.add_local_name(&mut names);
    names
}

type Checks = std::collections::BTreeMap<String, crate::mesh::status::Reachability>;
type CheckResult = (String, crate::mesh::status::Reachability, Option<String>);

fn record_check(
    (id, result, name): CheckResult,
    checks: &mut Checks,
    known_names: &mut crate::mesh::names::Names,
) -> (String, crate::mesh::status::Reachability) {
    checks.insert(id.clone(), result.clone());
    if let Some(name) = name {
        known_names.insert(id.clone(), name);
    }
    (id, result)
}

fn finish_checks(
    pending: &mut tokio::task::JoinSet<CheckResult>,
    checks: &mut Checks,
    known_names: &mut crate::mesh::names::Names,
) {
    // Cancellation must not erase ready results when collection yielded at the deadline.
    pending.abort_all();
    while let Some(completed) = pending.try_join_next() {
        if let Ok(completed) = completed {
            record_check(completed, checks, known_names);
        }
    }
}

async fn collect_checks(
    pending: &mut tokio::task::JoinSet<CheckResult>,
    checks: &mut Checks,
    known_names: &mut crate::mesh::names::Names,
    cached_names: impl std::future::Future<Output = crate::mesh::names::Names>,
    progress: &mpsc::Sender<crate::mesh::status::Progress>,
) {
    tokio::pin!(cached_names);
    let mut cache_loaded = false;
    let mut snapshot = crate::mesh::names::Names::new();
    while !pending.is_empty() {
        tokio::select! {
            cached = &mut cached_names, if !cache_loaded => {
                snapshot = cached;
                cache_loaded = true;
            }
            completed = pending.join_next() => {
                if let Some(Ok(completed)) = completed {
                    let (id, result) = record_check(completed, checks, known_names);
                    if let Ok(permit) = progress.try_reserve() {
                        let mut display_names = snapshot.clone();
                        display_names.extend(known_names.clone());
                        let event = crate::mesh::status::Progress::Checked(crate::mesh::status::Probe {
                            peer: id, result, names: display_names,
                        });
                        permit.send(event);
                    }
                }
            }
        }
    }
}

fn finish_status_names(
    status: &mut crate::mesh::pairing::Status,
    mut cached: crate::mesh::names::Names,
) {
    // Only names directly observed by this command override the final persisted snapshot.
    cached.extend(std::mem::take(&mut status.names));
    cached.retain(|id, _| status.members.contains(id));
    status.names = cached;
}

fn reconcile_checks(status: &crate::mesh::pairing::Status, checks: &mut Checks) {
    checks.retain(|id, _| status.members.contains(id) && Some(id) != status.endpoint.as_ref());
    for id in &status.members {
        if Some(id) != status.endpoint.as_ref() {
            checks.entry(id.clone()).or_insert_with(|| {
                crate::mesh::status::Reachability::Unknown {
                    message: "unknown (membership learned during check)".into(),
                }
            });
        }
    }
}

async fn execute(
    store: &crate::mesh::store::Handle,
    transport: &mesh_driver::Driver,
    mut command: crate::mesh::pairing::Command,
    progress: &mpsc::Sender<crate::mesh::status::Progress>,
) -> Result<crate::mesh::pairing::Output> {
    use crate::mesh::{
        pairing::{Command, Output},
        store::{ControlStore, Step},
    };
    let mutating = command.mutates();
    let pairing = matches!(command, Command::Pair { .. });
    let check_status = matches!(command, Command::CheckStatus);
    if matches!(command, Command::Reset | Command::Leave) {
        // Keep leave intent durable even if draining transport or publication fails.
        let intent = store
            .step(if matches!(command, Command::Leave) {
                Step::Leave
            } else {
                Step::Disable
            })
            .await;
        let suspended = transport.suspend().await;
        if let Err(error) = intent {
            return Err(Error::Invalid(format!(
                "could not persist transport shutdown intent: {error}; shutdown was requested for this daemon, but a restart may restore authorization"
            )));
        }
        suspended?;
    }
    if let Command::Pair { initial_sync, .. } = &mut command {
        *initial_sync = false;
    }
    let mut output = if matches!(command, Command::Sync) {
        Output::Synced(synchronize(store, transport, progress).await?)
    } else {
        let output = crate::mesh::pairing::run(store, command).await?;
        if mutating {
            if pairing {
                // Admission is complete before passive transport startup, which
                // must not turn a successful enrollment into a pairing failure.
                transport.resume();
            } else {
                let _ = transport.ensure().await?;
            }
        }
        output
    };
    match &mut output {
        Output::Status(status) | Output::Changed { status, .. } => {
            status.transport = transport.status()
        }
        _ => (),
    }
    if check_status && let Output::Status(status) = &mut output {
        let mut checks: std::collections::BTreeMap<_, _> = status
            .members
            .iter()
            .filter(|id| Some(*id) != status.endpoint.as_ref())
            .map(|id| {
                (
                    id.clone(),
                    crate::mesh::status::Reachability::Unknown {
                        message: "unknown (not checked before deadline)".into(),
                    },
                )
            })
            .collect();
        let mut checked_names = crate::mesh::names::Names::new();
        transport.add_local_name(&mut checked_names);
        if status.is_admitted() {
            let mut pending = tokio::task::JoinSet::new();
            let _ = tokio::time::timeout(std::time::Duration::from_secs(10), async {
                let Some(peer) = transport.ensure().await? else {
                    return Ok::<_, Error>(());
                };
                let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(8));
                for id in checks.keys() {
                    let id = id.clone();
                    let peer = peer.clone();
                    let slots = slots.clone();
                    pending.spawn(async move {
                        let _slot = slots
                            .acquire_owned()
                            .await
                            .expect("probe slots remain open");
                        let result = peer.check_transport(&id).await;
                        let name = result.as_ref().ok().and_then(Clone::clone);
                        (
                            id.clone(),
                            match result {
                                Ok(_) => crate::mesh::status::Reachability::Reachable,
                                Err(error) => {
                                    use crate::mesh::failure::Kind;
                                    let kind = Kind::of(&error);
                                    let message = if kind == Kind::Version {
                                        format!("update linn on peer {id}, then retry")
                                    } else {
                                        format!("unreachable at check time: {error}")
                                    };
                                    crate::mesh::status::Reachability::Failed { kind, message }
                                }
                            },
                            name,
                        )
                    });
                }
                collect_checks(
                    &mut pending,
                    &mut checks,
                    &mut checked_names,
                    names(store, transport),
                    progress,
                )
                .await;
                Ok(())
            })
            .await;
            finish_checks(&mut pending, &mut checks, &mut checked_names);
        } else {
            for result in checks.values_mut() {
                *result = crate::mesh::status::Reachability::Unknown {
                    message: "unknown (local transport is not authorized)".into(),
                };
            }
        }
        *status = crate::mesh::pairing::status(store).await?;
        reconcile_checks(status, &mut checks);
        status.transport = transport.status();
        status.reachability = Some(checks);
        checked_names.retain(|id, _| status.members.contains(id));
        status.names = checked_names;
    }
    match &mut output {
        Output::Status(status) | Output::Changed { status, .. } if status.endpoint.is_some() => {
            finish_status_names(status, names(store, transport).await);
            for job in &mut status.transport.jobs {
                job.report.names = status.names.clone();
            }
        }
        _ => (),
    }
    Ok(output)
}

async fn synchronize(
    store: &crate::mesh::store::Handle,
    transport: &mesh_driver::Driver,
    progress: &mpsc::Sender<crate::mesh::status::Progress>,
) -> Result<crate::mesh::jobs::Report> {
    use crate::mesh::{
        failure::Kind,
        status::Progress,
        store::{self as control, ControlStore, Step},
    };
    let result = async {
        store.step(Step::Finish(None)).await?;
        let Some(identity) = control::identity(store).await? else {
            return Ok(crate::mesh::jobs::Report {
                complete: true,
                ..Default::default()
            });
        };
        if identity.conflict {
            return Err(Kind::Conflict.error("mesh membership is conflicted"));
        }
        if !identity.enabled || identity.pending_leave {
            return Err(Kind::Authentication.error("mesh transport is disabled"));
        }
        let startup_time=crate::diagnostics::sync::start("startup_and_refresh");
        let preparation = async {
            let peer = transport.ensure().await?;
            match peer {
                Some(peer) => crate::mesh::peer::Startup::start(peer).await,
                None => Ok(crate::mesh::peer::Startup::default()),
            }
        };
        let client = crate::mesh::client::ControlClient::for_sync(&identity.service)?;
        let refresh = async {
            let name = transport.local_name();
            let result = crate::mesh::pairing::refresh_with_name(store, &client, &identity.key, None, name.as_deref()).await;
            (tokio::time::Instant::now(), result)
        };
        tokio::pin!(preparation, refresh);
        let (mut startup, verified_at) = tokio::select! {
            prepared = &mut preparation => {
                let startup = prepared?;
                let (at, result) = refresh.await;
                match result {
                    Ok(_) | Err(Error::MeshControl(crate::mesh::client::ControlError::Unavailable)) => (startup, at),
                    Err(error) => return Err(error),
                }
            }
            (at, result) = &mut refresh => {
                match result {
                    Ok(_) | Err(Error::MeshControl(crate::mesh::client::ControlError::Unavailable)) => (),
                    Err(error) => return Err(error),
                }
                (preparation.await?, at)
            }
        };
        let peer = transport
            .ensure()
            .await?
            .ok_or_else(|| Error::Invalid("peer transport is not running".into()))?;
        startup.verified(&peer, verified_at).await?;
        drop(startup_time);
        let run = crate::mesh::membership::random_id();
        let sync = peer.clone().sync_started(run.clone(), startup);
        tokio::pin!(sync);
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        let mut revision = None;
        loop {
            tokio::select! {
                result = &mut sync => return result,
                _ = tick.tick() => {
                    if let Ok(slot) = progress.try_reserve()
                        && let Some((current,job)) = peer.job_progress(&run,revision)
                    {
                        slot.send(Progress::Sync(job));
                        revision = Some(current);
                    }
                }
            }
        }
    }
    .await;
    store.step(Step::Finish(None)).await?;
    match result {
        Ok(mut report) => {
            report.names = names(store, transport).await;
            Ok(report)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::{
        pairing::Command,
        store::{self, Step},
    };
    #[tokio::test(start_paused = true)]
    async fn completed_checks_survive_a_blocked_name_read_and_deadline() {
        use crate::mesh::{
            names::Names,
            status::{Progress, Reachability},
            store::{ControlStore, Value},
        };
        let (store, mut requests) = store::channel();
        let cached = async {
            match store.step(Step::Names).await.unwrap() {
                Value::Names(names) => names,
                _ => panic!("names expected"),
            }
        };
        let mut pending = tokio::task::JoinSet::new();
        pending.spawn(async {
            (
                "fast".into(),
                Reachability::Reachable,
                Some("agent@macbook".into()),
            )
        });
        pending.spawn(std::future::pending::<CheckResult>());
        let mut checks = Checks::from([
            (
                "fast".into(),
                Reachability::Unknown {
                    message: "not checked".into(),
                },
            ),
            (
                "sleeping".into(),
                Reachability::Unknown {
                    message: "not checked".into(),
                },
            ),
        ]);
        let mut known_names = Names::new();
        let (progress, mut events) = mpsc::channel(4);
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            collect_checks(
                &mut pending,
                &mut checks,
                &mut known_names,
                cached,
                &progress,
            ),
        )
        .await;
        assert!(
            result.is_err(),
            "the sleeping peer must exhaust the deadline"
        );
        assert!(matches!(checks["fast"], Reachability::Reachable));
        assert!(matches!(checks["sleeping"], Reachability::Unknown { .. }));
        let Progress::Checked(probe) = events.try_recv().unwrap() else {
            panic!("checked progress expected")
        };
        assert_eq!(probe.peer, "fast");
        assert_eq!(probe.names["fast"], "agent@macbook");
        let request = requests.try_recv().unwrap();
        assert!(matches!(request.step, Step::Names));
        assert!(
            request.reply.is_closed(),
            "optional read is cancelled at the deadline"
        );
    }

    #[test]
    fn checked_status_reconciles_added_removed_and_local_members() {
        use crate::mesh::status::Reachability;
        let status = serde_json::from_value(serde_json::json!({
            "endpoint":"local","service":null,"head":null,"enabled":true,
            "pending_leave":false,"conflict":false,"members":["local","kept","added"],"revoked":["removed"]
        })).unwrap();
        let mut checks = Checks::from([
            ("kept".into(), Reachability::Reachable),
            ("removed".into(), Reachability::Reachable),
            ("local".into(), Reachability::Reachable),
        ]);
        reconcile_checks(&status, &mut checks);
        assert_eq!(checks.len(), 2);
        assert!(matches!(checks["kept"], Reachability::Reachable));
        assert!(matches!(checks["added"], Reachability::Unknown { .. }));
        assert!(!checks.contains_key("removed"));
        assert!(!checks.contains_key("local"));
    }

    #[tokio::test]
    async fn failed_transport_suspension_preserves_pending_self_revocation() {
        #[cfg(unix)]
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = root.path().join("store.db");
        let mut app = Application::new(path.clone());
        app.mesh_step(Step::CreateIdentity("https://mesh.example.test".into()))
            .await
            .unwrap();
        let (store, mut jobs) = store::channel();
        let (driver, task) =
            mesh_driver::Driver::start(store.clone(), &tokio::runtime::Handle::current(), false);
        // A stopped driver makes suspension fail before any service request.
        task.abort();
        let _ = task.await;
        let progress = mpsc::channel(2).0;
        let (result, ()) =
            tokio::join!(execute(&store, &driver, Command::Leave, &progress), async {
                let job = jobs.recv().await.unwrap();
                assert!(matches!(job.step, Step::Leave));
                let _ = job.reply.send(app.mesh_step(job.step).await);
                let _ = job.delivered.await;
            });
        assert!(result.is_err());
        drop(app);
        let replica = crate::storage::sync::Replica::open_private_mesh(&path)
            .await
            .unwrap();
        let identity = replica.mesh_identity().await.unwrap().unwrap();
        assert!(!identity.enabled);
        assert!(identity.pending_leave);
    }
    #[tokio::test]
    async fn failed_shutdown_intent_still_requests_transport_suspension() {
        let (store, mut jobs) = store::channel();
        let (driver, task) =
            mesh_driver::Driver::start(store.clone(), &tokio::runtime::Handle::current(), false);
        let cancellation = driver.cancellation();
        let progress = mpsc::channel(2).0;
        let (result, ()) =
            tokio::join!(execute(&store, &driver, Command::Leave, &progress), async {
                let job = jobs.recv().await.unwrap();
                assert!(matches!(job.step, Step::Leave));
                let _ = job
                    .reply
                    .send(Err(Error::Invalid("simulated storage exhaustion".into())));
            });
        assert!(
            result
                .err()
                .unwrap()
                .to_string()
                .contains("restart may restore authorization")
        );
        assert!(cancellation.has_changed().unwrap());
        task.abort();
        let _ = task.await;
    }
    #[tokio::test]
    #[ignore = "requires native UDP and local DNS-SD"]
    async fn native_refresh_denial_closes_speculation_without_opening_a_mesh_stream() {
        use crate::mesh::{membership::Membership, store::Value};
        use iroh::{Endpoint, RelayMode, address_lookup::memory::MemoryLookup, endpoint::presets};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let http = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let service = format!("http://{}", http.local_addr().unwrap());
        let root_key = iroh::SecretKey::generate();
        let target_key = iroh::SecretKey::generate();
        let state = Membership {
            head: "0".repeat(64),
            service: service.clone(),
            receipt_key: "0".repeat(64),
            roots: std::collections::BTreeSet::from([root_key.public().to_string()]),
            members: std::collections::BTreeSet::from([
                root_key.public().to_string(),
                target_key.public().to_string(),
            ]),
            revoked: Default::default(),
            invitations: Default::default(),
        };
        let identity = crate::storage::mesh::Identity {
            key: root_key,
            service: service.clone(),
            receipt_key: Some(state.receipt_key.clone()),
            head: Some(state.head.clone()),
            enabled: true,
            pending_leave: false,
            conflict: false,
        };
        let (store, mut requests) = store::channel();
        let membership = state.clone();
        let dispatcher = tokio::spawn(async move {
            while let Some(request) = requests.recv().await {
                let value = match request.step {
                    Step::Identity => Value::Identity(Some(crate::storage::mesh::Identity {
                        key: identity.key.clone(),
                        service: identity.service.clone(),
                        receipt_key: identity.receipt_key.clone(),
                        head: identity.head.clone(),
                        enabled: identity.enabled,
                        pending_leave: identity.pending_leave,
                        conflict: identity.conflict,
                    })),
                    Step::Membership(_) => Value::Membership(Some(membership.clone())),
                    Step::Finish(None) => Value::Done,
                    _ => panic!("denied refresh must not begin data or membership mutation"),
                };
                let _ = request.reply.send(Ok(value));
            }
        });
        let target = Endpoint::builder(presets::Minimal)
            .secret_key(target_key)
            .clear_ip_transports()
            .bind_addr("0.0.0.0:0")
            .unwrap()
            .clear_address_lookup()
            .relay_mode(RelayMode::Disabled)
            .alpns(vec![crate::mesh::wire::ALPN.to_vec()])
            .bind()
            .await
            .unwrap();
        let advertisement =
            crate::mesh::discovery::LocalLookup::start(&target, MemoryLookup::new(), &state)
                .unwrap();
        let (connected, accepted) = tokio::sync::oneshot::channel();
        let accepting = target.clone();
        let target_task = tokio::spawn(async move {
            let connection = tokio::time::timeout(Duration::from_secs(4), async {
                accepting.accept().await.unwrap().await.unwrap()
            })
            .await
            .expect("speculation must connect before membership refresh resolves");
            let _ = connected.send(());
            tokio::time::timeout(Duration::from_secs(2), async {
                tokio::select! {
                    biased;
                    _ = connection.closed() => (),
                    stream = connection.accept_bi() => assert!(stream.is_err(), "no mesh stream is permitted before verification"),
                }
            }).await.expect("denial must promptly close the speculative connection");
        });
        let server = tokio::spawn(async move {
            let mut accepted = Some(accepted);
            loop {
                let (mut socket, _) = http.accept().await.unwrap();
                let mut bytes = Vec::new();
                let history = loop {
                    let mut chunk = [0; 4096];
                    let n = socket.read(&mut chunk).await.unwrap();
                    assert!(n > 0);
                    bytes.extend_from_slice(&chunk[..n]);
                    assert!(bytes.len() < 64 * 1024);
                    if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                        let headers = std::str::from_utf8(&bytes[..end]).unwrap();
                        let length = headers
                            .lines()
                            .find_map(|line| {
                                line.split_once(':')
                                    .filter(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                                    .map(|(_, value)| value.trim().parse::<usize>().unwrap())
                            })
                            .unwrap_or(0);
                        if bytes.len() >= end + 4 + length {
                            break headers.starts_with("POST /v2/history ");
                        }
                    }
                };
                if history {
                    if let Some(accepted) = accepted.take() {
                        tokio::time::timeout(Duration::from_secs(4), accepted)
                            .await
                            .unwrap()
                            .unwrap();
                    }
                    socket.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
                    continue;
                }
                socket.write_all(b"HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
            }
        });
        let (driver, running) =
            mesh_driver::Driver::start(store.clone(), &tokio::runtime::Handle::current(), true);
        let (progress, _updates) = mpsc::channel(8);
        let error = synchronize(&store, &driver, &progress).await.unwrap_err();
        assert!(matches!(
            error,
            Error::MeshControl(crate::mesh::client::ControlError::Unauthorized)
        ));
        assert!(driver.status().jobs.is_empty());
        target_task.await.unwrap();
        server.abort();
        driver.quit().await.unwrap();
        running.await.unwrap().unwrap();
        advertisement.stop();
        target.close().await;
        dispatcher.abort();
    }
}

#[cfg(test)]
mod checked_status_regressions {
    use super::*;
    use crate::mesh::{
        failure::Kind,
        names::Names,
        status::{Probe, Progress, Reachability},
    };

    #[tokio::test(start_paused = true)]
    async fn final_names_preserve_direct_observations_and_newer_persisted_names() {
        let mut pending = tokio::task::JoinSet::new();
        pending.spawn(async {
            tokio::time::sleep(Duration::from_millis(1)).await;
            ("a".into(), Reachability::Reachable, Some("direct-a".into()))
        });
        let snapshot = Names::from([
            ("a".into(), "stale-a".into()),
            ("b".into(), "stale-b".into()),
        ]);
        let mut observed = Names::new();
        let (progress, _events) = mpsc::channel(2);
        collect_checks(
            &mut pending,
            &mut Checks::new(),
            &mut observed,
            std::future::ready(snapshot),
            &progress,
        )
        .await;
        assert_eq!(
            observed.len(),
            1,
            "a progress snapshot is not a direct observation"
        );
        let mut status: crate::mesh::pairing::Status = serde_json::from_value(serde_json::json!({
            "endpoint":null,"service":null,"head":null,"enabled":true,"pending_leave":false,"conflict":false,"members":["a","b"],"revoked":["removed"]
        })).unwrap();
        status.names = observed;
        finish_status_names(
            &mut status,
            Names::from([
                ("a".into(), "persisted-a".into()),
                ("b".into(), "new-b".into()),
                ("removed".into(), "removed-name".into()),
            ]),
        );
        assert_eq!(status.names["a"], "direct-a");
        assert_eq!(status.names["b"], "new-b");
        assert!(!status.names.contains_key("removed"));
    }

    #[tokio::test(start_paused = true)]
    async fn deadline_keeps_checks_completed_before_collection_was_scheduled() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let finished = Arc::new(AtomicUsize::new(0));
        let mut pending = tokio::task::JoinSet::new();
        for index in 0..256 {
            let finished = finished.clone();
            pending.spawn(async move {
                finished.fetch_add(1, Ordering::SeqCst);
                (index.to_string(), Reachability::Reachable, None)
            });
        }
        while finished.load(Ordering::SeqCst) != 256 {
            tokio::task::yield_now().await;
        }
        let mut checks = Checks::new();
        let mut names = Names::new();
        let (progress, _events) = mpsc::channel(2);
        let deadline = tokio::time::timeout(
            Duration::from_secs(10),
            collect_checks(
                &mut pending,
                &mut checks,
                &mut names,
                std::future::pending::<Names>(),
                &progress,
            ),
        );
        // All peer tasks finished before the command was next scheduled at its deadline.
        tokio::time::advance(Duration::from_secs(10)).await;
        let _ = deadline.await;
        finish_checks(&mut pending, &mut checks, &mut names);
        assert_eq!(
            checks.len(),
            256,
            "ready peer outcomes were discarded at the deadline"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn slow_cache_keeps_previously_known_offline_names() {
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let mut pending = tokio::task::JoinSet::new();
        let a_task = a.clone();
        pending.spawn(async move {
            (
                a_task,
                Reachability::Reachable,
                Some("agent@macbook".into()),
            )
        });
        let b_task = b.clone();
        pending.spawn(async move {
            (
                b_task,
                Reachability::Failed {
                    kind: Kind::Offline,
                    message: "offline".into(),
                },
                None,
            )
        });
        let snapshot = Names::from([
            (a.clone(), "agent@macbook".into()),
            (b.clone(), "agent@macbook".into()),
        ]);
        let final_snapshot = snapshot.clone();
        let cached = async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            snapshot
        };
        let mut checks = Checks::new();
        let mut names = Names::new();
        let (progress, _events) = mpsc::channel(4);
        collect_checks(&mut pending, &mut checks, &mut names, cached, &progress).await;
        let mut status: crate::mesh::pairing::Status = serde_json::from_value(serde_json::json!({
            "endpoint":null,"service":null,"head":null,"enabled":true,"pending_leave":false,"conflict":false,"members":[a,b],"revoked":[]
        })).unwrap();
        status.names = names;
        finish_status_names(&mut status, final_snapshot);
        assert_eq!(
            status.names.get(&b).map(String::as_str),
            Some("agent@macbook"),
            "previously cached offline name was lost"
        );
        assert_eq!(
            crate::mesh::names::label(&a, &status.names).as_deref(),
            Some("agent@macbook (AAAA)")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn slow_progress_keeps_all_completed_check_results() {
        let mut pending = tokio::task::JoinSet::new();
        pending.spawn(async { ("first".into(), Reachability::Reachable, None) });
        pending.spawn(async { ("second".into(), Reachability::Reachable, None) });
        tokio::task::yield_now().await;
        let mut checks = Checks::from([
            (
                "first".into(),
                Reachability::Unknown {
                    message: "not checked".into(),
                },
            ),
            (
                "second".into(),
                Reachability::Unknown {
                    message: "not checked".into(),
                },
            ),
        ]);
        let mut names = Names::new();
        let (progress, _events) = mpsc::channel(1);
        progress
            .send(Progress::Checked(Probe {
                peer: "already sent".into(),
                result: Reachability::Reachable,
                names: Names::new(),
            }))
            .await
            .unwrap();
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            collect_checks(
                &mut pending,
                &mut checks,
                &mut names,
                std::future::ready(Names::new()),
                &progress,
            ),
        )
        .await;
        assert!(
            result.is_ok(),
            "slow progress delivery must not hold up completed checks"
        );
        assert!(
            checks
                .values()
                .all(|r| matches!(r, Reachability::Reachable)),
            "an already completed check remained unknown: {}",
            serde_json::to_string(&checks).unwrap()
        );
    }
}
