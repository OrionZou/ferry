//! Keeps the clipboard folder (see [`super::remote_clipboard`]) the same on all of the signed-in
//! account's Ferry installations, through the account's clipboard in the Supabase project.
//!
//! A sync downloads the files other installations added, removes those they removed (to make
//! room), uploads the files added here (removing the account's least recently used files first
//! when they would not fit), and carries over when each file was last used. Which files were
//! in the account's clipboard at the last sync is kept in the folder, so that a file missing
//! from the account was removed there rather than added here.

use std::time::Duration;

use session_relay::clipboard::sync_folder;
use warpui::r#async::Timer;
use warpui::{Entity, ModelContext, SingletonEntity};

use super::remote_clipboard::{self, MAX_TOTAL_BYTES};
use crate::terminal::shared_session::relay::relay_access;

/// How often the account's clipboard is checked for files added elsewhere.
const SYNC_INTERVAL: Duration = Duration::from_secs(60);

pub enum ClipboardSyncEvent {
    /// Files were added to or removed from the folder: attached hosts should get them.
    FolderChanged,
}

pub struct ClipboardSync {
    running: bool,
    /// Sync again once the running sync is done.
    again: bool,
}

impl Entity for ClipboardSync {
    type Event = ClipboardSyncEvent;
}

impl SingletonEntity for ClipboardSync {}

impl ClipboardSync {
    pub fn new(ctx: &mut ModelContext<Self>) -> Self {
        let me = Self {
            running: false,
            again: false,
        };
        Self::schedule(Duration::from_secs(5), ctx);
        me
    }

    /// One that never syncs on its own, for tests.
    #[cfg(test)]
    pub fn mock(_ctx: &mut ModelContext<Self>) -> Self {
        Self {
            running: false,
            again: false,
        }
    }

    fn schedule(after: Duration, ctx: &mut ModelContext<Self>) {
        ctx.spawn(async move { Timer::after(after).await }, |me, _, ctx| {
            me.sync(ctx);
            Self::schedule(SYNC_INTERVAL, ctx);
        });
    }

    /// Syncs the folder with the account's clipboard now, or once the sync under way is done.
    pub fn sync(&mut self, ctx: &mut ModelContext<Self>) {
        if self.running {
            self.again = true;
            return;
        }
        let Some(access) = relay_access(ctx) else {
            return;
        };
        self.running = true;
        self.again = false;
        let backend = access.backend;
        let user_id = access.identity.user_id;
        ctx.spawn(
            async move {
                sync_folder(
                    &backend,
                    &user_id,
                    &remote_clipboard::dir(),
                    MAX_TOTAL_BYTES,
                )
                .await
            },
            |me, result, ctx| {
                me.running = false;
                match result {
                    Ok(true) => ctx.emit(ClipboardSyncEvent::FolderChanged),
                    Ok(false) => {}
                    Err(error) => log::warn!("Could not sync the clipboard: {error:#}"),
                }
                if me.again {
                    me.sync(ctx);
                }
            },
        );
    }
}
