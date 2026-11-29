use session_sharing_protocol::common::{Guest, Role, SessionId};
use warpui::{Entity, ModelContext, SingletonEntity};

use crate::drive::sharing::SharingAccessLevel;
pub struct SessionPermissionsManager {}

impl SessionPermissionsManager {
    pub(crate) fn new(_ctx: &mut ModelContext<Self>) -> Self {
        Self {}
    }

    pub(crate) fn updated_guests(
        &mut self,
        ctx: &mut ModelContext<Self>,
        session_id: SessionId,
        guests: Vec<Guest>,
    ) {
        ctx.emit(SessionPermissionsEvent::GuestsUpdated { session_id, guests });
    }

    pub(crate) fn updated_link_permissions(
        &mut self,
        session_id: SessionId,
        role: Option<Role>,
        ctx: &mut ModelContext<Self>,
    ) {
        let access_level = role.map(|role| role.into());
        ctx.emit(SessionPermissionsEvent::LinkPermissionsUpdated {
            session_id,
            access_level,
        });
    }
}

pub enum SessionPermissionsEvent {
    GuestsUpdated {
        session_id: SessionId,
        guests: Vec<Guest>,
    },
    LinkPermissionsUpdated {
        session_id: SessionId,
        access_level: Option<SharingAccessLevel>,
    },
}

impl Entity for SessionPermissionsManager {
    type Event = SessionPermissionsEvent;
}

impl SingletonEntity for SessionPermissionsManager {}
