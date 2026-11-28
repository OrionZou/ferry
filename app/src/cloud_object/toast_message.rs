use warpui::AppContext;

use super::{CloudObject, GenericStringObjectFormat, JsonObjectType, ObjectType};
use crate::server::cloud_objects::update_manager::{
    InitiatedBy, ObjectOperation, OperationSuccessType,
};

pub struct CloudObjectToastMessage;

impl CloudObjectToastMessage {
    pub fn toast_message(
        object: &dyn CloudObject,
        operation: &ObjectOperation,
        success_type: &OperationSuccessType,
        app: &AppContext,
    ) -> Option<String> {
        // The type name is an English identifier; translate it (and its lowercase form) for display.
        let object_name = object.model_type_name().to_owned();
        let object_name_lowercase = object_name.to_ascii_lowercase();
        let object_name = i18n::tr(&object_name);
        let object_name_lowercase = i18n::tr(&object_name_lowercase);

        match (object.object_type(), operation, success_type) {
            // We should only show toasts for creates initiated by the user, not by the system
            (_, ObjectOperation::Create { initiated_by: InitiatedBy::User }, OperationSuccessType::Success) => {
                let containing_object_name = object.containing_object_name(app);
                Some(i18n::tr!(
                    "{object_name} saved to {containing_object_name}",
                    object_name = object_name,
                    containing_object_name = containing_object_name
                ))
            }
            // notebooks intentionally do not have an update message, as they are updated
            // as the user types and so toasts would be VERY noisy
            (
                ObjectType::Notebook,
                ObjectOperation::Update,
                OperationSuccessType::Success,
            ) => None,
            (_, ObjectOperation::Update, OperationSuccessType::Success) => {
                Some(i18n::tr!("{object_name} updated", object_name = object_name))
            }
            (_, ObjectOperation::Trash, OperationSuccessType::Success) => {
                Some(i18n::tr!("{object_name} trashed", object_name = object_name))
            }
            (_, ObjectOperation::Untrash, OperationSuccessType::Success) => {
                Some(i18n::tr!("{object_name} restored", object_name = object_name))
            }
            (_, ObjectOperation::Create { initiated_by: InitiatedBy::User }, OperationSuccessType::Failure) => {
                Some(i18n::tr!(
                    "Failed to create {object_name}",
                    object_name = object_name_lowercase
                ))
            }
            (_, ObjectOperation::Create { initiated_by: InitiatedBy::User }, OperationSuccessType::Denied(message)) => {
                Some(message.to_string())
            }
            (_, ObjectOperation::Update, OperationSuccessType::Failure) => {
                Some(i18n::tr!(
                    "Failed to update {object_name}",
                    object_name = object_name_lowercase
                ))
            }
            (_, ObjectOperation::Trash, OperationSuccessType::Failure) => {
                Some(i18n::tr!(
                    "Failed to trash {object_name}",
                    object_name = object_name_lowercase
                ))
            }
            (_, ObjectOperation::Untrash, OperationSuccessType::Failure) => {
                Some(i18n::tr!(
                    "Failed to restore {object_name}",
                    object_name = object_name_lowercase
                ))
            }
            // We should only show deletion failure toasts for user-initiated deletions.
            (_, ObjectOperation::Delete { initiated_by: InitiatedBy::User }, OperationSuccessType::Failure) => {
                Some(i18n::tr!(
                    "Failed to delete {object_name}",
                    object_name = object_name_lowercase
                ))
            }
            (
                ObjectType::Workflow,
                ObjectOperation::Update,
                OperationSuccessType::Rejection,
            ) => {
                Some(i18n::tr("This workflow could not be saved because changes were made while you were editing.").to_string())
            }
            (
                ObjectType::GenericStringObject(GenericStringObjectFormat::Json(JsonObjectType::EnvVarCollection)),
                ObjectOperation::Update,
                OperationSuccessType::Rejection,
            ) => {
                Some(i18n::tr("Environment variables could not be saved because changes were made while you were editing.").to_string())
            }
            (_, ObjectOperation::TakeEditAccess, OperationSuccessType::Failure) => {
                Some(i18n::tr!(
                    "Failed to start editing {object_name}",
                    object_name = object_name_lowercase
                ))
            }
            (_, ObjectOperation::UpdatePermissions, OperationSuccessType::Success) => {
                Some(i18n::tr!(
                    "Successfully updated permissions for {object_name}",
                    object_name = object_name_lowercase
                ))
            }
            (_, ObjectOperation::UpdatePermissions, OperationSuccessType::Failure) => {
                Some(i18n::tr!(
                    "Failed to update permissions for {object_name}",
                    object_name = object_name_lowercase
                ))
            }
            _ => None,
        }
    }

    pub fn toast_deletion_confirm_message(
        num_objects: i32,
        operation: &ObjectOperation,
        success_type: &OperationSuccessType,
    ) -> Option<String> {
        let count_objects_message = match num_objects {
            1 => i18n::tr("1 object").to_string(),
            n => {
                i18n::tr!("{count} objects", count = n)
            }
        };
        match (operation, success_type) {
            // We should only show deletion failure toasts for user-initiated deletions.
            (
                ObjectOperation::Delete {
                    initiated_by: InitiatedBy::User,
                },
                OperationSuccessType::Success,
            ) => Some(i18n::tr!(
                "{objects} deleted forever",
                objects = count_objects_message
            )),
            _ => None,
        }
    }
}
