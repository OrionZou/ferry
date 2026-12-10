//! Pairing requests from the account's phones: Ferry for iPhone asks this computer to let its
//! key in (a pending row of the backend's `device_pairings`, addressed to this installation's
//! device id). The request is shown with the code the phone shows; when the user allows it,
//! the key goes into `~/.ssh/authorized_keys` and the phone learns the login name and this SSH
//! server's host key fingerprints. A phone that unpairs asks for the key to be taken out again.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use async_io::Timer;
use remote_hosts::device;
use remote_hosts::pairing::{self, PairingRequest};
use serde_json::json;
use warpui::{Entity, ModelContext, SingletonEntity};

use crate::terminal::shared_session::relay::relay_access;

/// How often the backend is asked for new requests while signed in.
const POLL_INTERVAL: Duration = Duration::from_secs(6);

pub enum DevicePairingsEvent {
    /// A request is waiting for the user's answer (see [`DevicePairings::pending`]).
    Requested,
    /// The request shown was answered (or withdrawn).
    Answered,
}

pub struct DevicePairings {
    device_id: String,
    home: PathBuf,
    /// The request shown to the user, if any.
    pending: Option<PairingRequest>,
    /// Requests already shown or answered here, which are not shown again.
    seen: HashSet<String>,
    polling: bool,
}

impl Entity for DevicePairings {
    type Event = DevicePairingsEvent;
}

impl SingletonEntity for DevicePairings {}

impl DevicePairings {
    pub fn new(ctx: &mut ModelContext<Self>) -> Self {
        let model = Self {
            device_id: super::load_or_create_device_id(&warp_core::paths::data_dir()),
            home: dirs::home_dir().unwrap_or_default(),
            pending: None,
            seen: HashSet::new(),
            polling: false,
        };
        model.schedule_poll(Duration::from_secs(15), ctx);
        model
    }

    /// A model that never asks the backend, and touches no files.
    #[cfg(test)]
    pub fn new_for_test() -> Self {
        Self {
            device_id: String::new(),
            home: PathBuf::new(),
            pending: None,
            seen: HashSet::new(),
            polling: false,
        }
    }

    /// The request waiting for the user's answer.
    pub fn pending(&self) -> Option<&PairingRequest> {
        self.pending.as_ref()
    }

    fn schedule_poll(&self, delay: Duration, ctx: &mut ModelContext<Self>) {
        ctx.spawn(Timer::after(delay), |me, _, ctx| {
            me.poll(ctx);
            me.schedule_poll(POLL_INTERVAL, ctx);
        });
    }

    fn poll(&mut self, ctx: &mut ModelContext<Self>) {
        if self.polling {
            return;
        }
        let Some(access) = relay_access(ctx) else {
            return;
        };
        self.polling = true;
        let device_id = self.device_id.clone();
        ctx.spawn(
            async move {
                let now = chrono::Utc::now().to_rfc3339();
                access
                    .backend
                    .device_pairings(&device_id, &["pending", "revoke_requested"], &now)
                    .await
            },
            |me, result, ctx| {
                me.polling = false;
                match result {
                    Ok(rows) => me.on_requests(rows, ctx),
                    Err(error) => log::debug!("Could not check pairing requests: {error:#}"),
                }
            },
        );
    }

    fn on_requests(&mut self, rows: Vec<serde_json::Value>, ctx: &mut ModelContext<Self>) {
        let requests: Vec<PairingRequest> = rows
            .into_iter()
            .filter_map(|row| serde_json::from_value(row).ok())
            .collect();
        for request in requests
            .iter()
            .filter(|request| request.status == "revoke_requested")
        {
            self.revoke(request.id.clone(), ctx);
        }
        // A request shown but no longer pending was withdrawn or answered elsewhere.
        if let Some(shown) = &self.pending {
            if !requests
                .iter()
                .any(|request| request.id == shown.id && request.status == "pending")
            {
                self.pending = None;
                ctx.emit(DevicePairingsEvent::Answered);
            }
        }
        if self.pending.is_none() {
            if let Some(request) = requests
                .into_iter()
                .find(|request| request.status == "pending" && !self.seen.contains(&request.id))
            {
                self.seen.insert(request.id.clone());
                self.pending = Some(request);
                ctx.emit(DevicePairingsEvent::Requested);
            }
        }
    }

    /// Answers the request shown: allowing it lets the phone's key in.
    pub fn answer(&mut self, allow: bool, ctx: &mut ModelContext<Self>) {
        let Some(request) = self.pending.take() else {
            return;
        };
        ctx.emit(DevicePairingsEvent::Answered);
        let update = if allow {
            match pairing::install_key(&self.home, &request.id, &request.public_key) {
                Ok(()) => json!({
                    "status": "approved",
                    "username": device::local_username(),
                    "host_keys": pairing::host_key_fingerprints(),
                }),
                Err(error) => {
                    log::warn!("Could not add the phone's key to authorized_keys: {error}");
                    json!({ "status": "denied" })
                }
            }
        } else {
            json!({ "status": "denied" })
        };
        self.send_update(request.id, update, ctx);
    }

    /// Takes a paired phone's key out, as it asked.
    fn revoke(&mut self, id: String, ctx: &mut ModelContext<Self>) {
        if let Err(error) = pairing::remove_key(&self.home, &id) {
            log::warn!("Could not remove an unpaired phone's key: {error}");
            return;
        }
        self.send_update(id, json!({ "status": "revoked" }), ctx);
    }

    fn send_update(&self, id: String, update: serde_json::Value, ctx: &mut ModelContext<Self>) {
        let Some(access) = relay_access(ctx) else {
            return;
        };
        ctx.spawn(
            async move { access.backend.update_device_pairing(&id, update).await },
            |_, result, _| {
                if let Err(error) = result {
                    log::warn!("Could not answer a pairing request: {error:#}");
                }
            },
        );
    }
}
