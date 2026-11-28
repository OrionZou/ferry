use super::ServerExperiment;

/// Experiments that older builds persisted to the `server_experiments` table but that this build
/// no longer knows about must be rejected (and thus skipped when loading from sqlite) rather than
/// panicking.
#[test]
fn from_string_rejects_removed_experiments() {
    for name in [
        "DISABLE_AGENT_MODE_EXPERIMENT",
        "AGENT_MODE_ANALYTICS_EXPERIMENT",
        "CODEBASE_CONTEXT_EXPERIMENT",
        "CODEBASE_CONTEXT_CONTROL",
        "BUILD_PLAN_AUTO_RELOAD_CONTROL",
        "BUILD_PLAN_AUTO_RELOAD_BANNER_TOGGLE",
        "BUILD_PLAN_AUTO_RELOAD_POST_PURCHASE_MODAL",
        "PROMPT_SUGGESTIONS_VIA_MAA_CONTROL",
        "PROMPT_SUGGESTIONS_VIA_MAA_EXPERIMENT",
        "OZ_MULTI_HARNESS_CONTROL",
        "OZ_MULTI_HARNESS_EXPERIMENT",
        "SUGGESTED_CODE_DIFFS_CONTROL",
        "SUGGESTED_CODE_DIFFS_EXPERIMENT",
    ] {
        assert!(
            ServerExperiment::from_string(name.to_owned()).is_err(),
            "{name} should no longer be recognized"
        );
    }
}

#[test]
fn from_string_round_trips_known_experiments() {
    for experiment in [
        ServerExperiment::SessionSharingExperiment,
        ServerExperiment::SessionSharingControl,
    ] {
        assert_eq!(
            ServerExperiment::from_string(experiment.to_string()).ok(),
            Some(experiment)
        );
    }
}
