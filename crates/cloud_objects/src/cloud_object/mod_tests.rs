use super::JsonObjectType;

/// Object types written by older builds for AI-only objects are no longer known. Readers rely on
/// the conversion failing to skip those rows.
#[test]
fn json_object_types_of_removed_ai_objects_are_rejected() {
    for removed in [
        "AIFACT",
        "MCPSERVER",
        "AIEXECUTIONPROFILE",
        "TEMPLATABLEMCPSERVER",
        "CLOUDENVIRONMENT",
        "SCHEDULEDAMBIENTAGENT",
        "CLOUDAGENTCONFIG",
    ] {
        assert!(JsonObjectType::try_from(removed).is_err(), "{removed}");
    }

    for kept in [
        JsonObjectType::Preference,
        JsonObjectType::EnvVarCollection,
        JsonObjectType::WorkflowEnum,
    ] {
        assert_eq!(JsonObjectType::try_from(kept.as_str()).ok(), Some(kept));
    }
}
