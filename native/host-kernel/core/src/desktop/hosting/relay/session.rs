//! Grant refresh and control sockets run on the same runtime as direct devices.
//! Dropping a route cancels the pending upgrades and the devices it accepted.

use super::super::{direct::Host, fs_safe::now_unix_ms};
use super::control::{self, Event, Identity};
use super::grant::{self, Grant};
use super::{Node, Run, Status};
use crate::desktop::account::SecretBytes;
use futures_util::{StreamExt, stream::FuturesUnordered};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::sleep;

const RETRY: Duration = Duration::from_secs(60);
const RENEW_MS: u64 = 10 * 60_000;

fn remaining(expiry: u64) -> Duration {
    Duration::from_millis(expiry.saturating_sub(now_unix_ms() as u64))
}

async fn load(run: &Arc<Run>) -> Result<Grant, &'static str> {
    let owner = run.clone();
    tokio::task::spawn_blocking(move || grant::load(&owner.config))
        .await
        .map_err(|_| "unavailable")?
}

pub(super) async fn maintain(host: Arc<Host>, run: Arc<Run>, serial: &mut u64) {
    loop {
        let profile = run.config.profile.clone();
        let identity = tokio::task::spawn_blocking(move || control::identity(&profile)).await;
        let reason = match identity {
            Ok(Ok(identity)) => match load(&run).await {
                Ok(mut grant) => loop {
                    match online(&host, &run, &identity, grant, serial).await {
                        Ok(new) => grant = new,
                        Err(reason) => break reason,
                    }
                },
                Err(reason) => reason,
            },
            _ => "identity",
        };
        let mut retry = run.retry.subscribe();
        run.update(|s| {
            *s = Status {
                issue: Some(reason),
                ..Default::default()
            }
        });
        // Avoid repeatedly opening a damaged key store or a revoked account.
        let transient = !matches!(
            reason,
            "identity" | "account_changed" | "signed_out" | "unsupported"
        );
        tokio::select! {
            _ = retry.changed() => {}
            _ = sleep(RETRY), if transient => {}
        }
        run.update(|s| *s = Status::default());
    }
}

async fn online(
    host: &Arc<Host>,
    run: &Arc<Run>,
    identity: &Identity,
    grant: Grant,
    serial: &mut u64,
) -> Result<Grant, &'static str> {
    let Grant {
        token,
        mut expires_at,
        community,
        official,
    } = grant;
    let main = grant::main_region();
    let community = community && run.config.community;
    let official = official && run.config.official;
    run.update(|s| {
        *s = Status {
            identity: Some((identity.id.clone(), identity.id_bytes)),
            expires_at,
            official,
            ..Default::default()
        };
        if community {
            s.nodes.push(Node::connecting(main.clone()));
        }
    });
    let (token_tx, token_rx) = watch::channel(Arc::new(token));
    let mut retry = run.retry.subscribe();
    let renew = async {
        loop {
            let wait = remaining(expires_at).saturating_sub(Duration::from_millis(RENEW_MS));
            let mut delay = wait.max(Duration::from_secs(30));
            loop {
                let refresh = async {
                    tokio::select! {
                        _ = sleep(delay) => {}
                        _ = retry.changed(), if run.config.official && !official => {}
                    }
                    load(run).await
                };
                let next = match tokio::time::timeout(remaining(expires_at), refresh)
                    .await
                    .map_err(|_| "unauthorized")?
                {
                    Ok(fresh) => fresh,
                    Err("unavailable") => {
                        run.update(|s| s.issue = Some("retrying"));
                        delay = RETRY;
                        continue;
                    }
                    Err(reason) => return Err(reason),
                };
                if (next.official && run.config.official) != official {
                    return Ok(next);
                }
                expires_at = next.expires_at;
                run.update(|s| {
                    if s.issue == Some("retrying") {
                        s.issue = None;
                    }
                    s.expires_at = expires_at;
                });
                token_tx.send_replace(Arc::new(next.token));
                break;
            }
        }
    };
    // A slow or invalid region list must never delay or replace the fixed community relay.
    tokio::select! {
        result = renew => result,
        reason = node(host,run,0,&main,identity,token_rx.clone()), if community => Err(reason),
        reason = regional(host,run,identity,official,serial,token_rx.clone()), if community || official => Err(reason),
    }
}

async fn regional(
    host: &Arc<Host>,
    run: &Arc<Run>,
    identity: &Identity,
    official: bool,
    serial: &mut u64,
    token: watch::Receiver<Arc<SecretBytes>>,
) -> &'static str {
    let mut retry = run.retry.subscribe();
    let mut current: Vec<grant::Region> = Vec::new();
    let first = usize::from(run.config.community);
    let mut delay = Duration::ZERO;
    loop {
        let mut sockets = FuturesUnordered::new();
        for (index, region) in current.iter().enumerate() {
            sockets.push(node(
                host,
                run,
                first + index,
                region,
                identity,
                token.clone(),
            ));
        }
        let update = async {
            loop {
                tokio::select! {
                    _ = retry.changed() => {}
                    _ = sleep(delay) => {}
                }
                let owner = run.clone();
                let floor = *serial;
                let language = run.preferences().language.clone();
                let list = tokio::task::spawn_blocking(move || {
                    grant::regional_nodes(&owner.config, official, &language, floor)
                })
                .await;
                if let Ok(Ok((regions, next))) = list {
                    *serial = next;
                    delay = Duration::from_secs(600);
                    run.update(|s| {
                        s.listed = true;
                        if s.issue == Some("regions") {
                            s.issue = None;
                        }
                    });
                    if regions != current {
                        return regions;
                    }
                } else {
                    run.update(|s| s.issue = Some("regions"));
                    delay = RETRY;
                }
            }
        };
        let next = tokio::select! {
            Some(reason) = sockets.next(), if !sockets.is_empty() => return reason,
            next = update => next,
        };
        drop(sockets);
        current = next;
        run.update(|s| {
            s.nodes.truncate(first);
            s.nodes
                .extend(current.iter().cloned().map(Node::connecting));
        });
    }
}

async fn node(
    host: &Arc<Host>,
    run: &Arc<Run>,
    index: usize,
    region: &grant::Region,
    identity: &Identity,
    token: watch::Receiver<Arc<SecretBytes>>,
) -> &'static str {
    let mut retry = run.retry.subscribe();
    let mut failures = 0;
    loop {
        if remaining(run.status().expires_at).is_zero() {
            return "unauthorized";
        }
        let (tx, mut rx) = mpsc::channel(16);
        let connection = control::run(region, identity, token.clone(), tx, run.measure.subscribe());
        tokio::pin!(connection);
        let mut devices = JoinSet::new();
        let reason = loop {
            tokio::select! {
                result = &mut connection => break result.err().unwrap_or("closed"),
                Some(event) = rx.recv() => match event {
                    _ if remaining(run.status().expires_at).is_zero() => return "unauthorized",
                    Event::Ready => {
                        failures = 0;
                        run.update(|s| s.nodes[index].state = "connected");
                    }
                    Event::Rtt(rtt) => run.update(|s| {
                        let node = &mut s.nodes[index];
                        node.rtt = Some(rtt);
                        node.measuring = false;
                    }),
                    Event::Accepted(socket) => {
                        let owner = run.clone();
                        if !tokio::task::spawn_blocking(move || {
                            super::peek_account_id(&owner.config.profile) == owner.config.account
                        }).await.unwrap_or(false) {
                            return "account_changed";
                        }
                        devices.spawn(host.clone().accept_relay(socket));
                    }
                },
                Some(_) = devices.join_next(), if !devices.is_empty() => {}
            }
        };
        drop(devices);
        let state = match reason {
            "unauthorized" => return "unauthorized",
            "replaced" => "conflict",
            "forbidden" | "too_many" => "refused",
            _ => "retrying",
        };
        run.update(|s| {
            let node = &mut s.nodes[index];
            node.state = state;
            node.rtt = None;
            node.measuring = false;
        });
        let delay = if state == "refused" || reason == "drain" {
            Duration::from_secs(30)
        } else {
            Duration::from_millis((500u64 << failures).min(30_000))
        };
        failures = (failures + 1).min(6);
        tokio::select! {
            _ = retry.changed() => failures = 0,
            _ = sleep(delay), if state != "conflict" => {}
        }
        run.update(|s| s.nodes[index].state = "connecting");
    }
}
