use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use enum_iterator::{cardinality, Sequence};
#[cfg(feature = "test-util")]
pub use overrides::{get_overrides, set_overrides};

#[derive(Copy, Clone, Hash, PartialEq, Eq, Debug, Sequence)]
pub enum FeatureFlag {
    Changelog,
    CocoaSentry,
    CrashReporting,
    DebugMode,
    Autoupdate,
    LogExpensiveFramesInSentry,
    WithSandboxTelemetry,
    RecordAppActiveEvents,

    WelcomeTips,
    ThinStrokes,
    WelcomeBlock,
    KnowledgeSidebar,

    RuntimeFeatureFlags,

    /// Enables cloud object related features for an explicit allowlist of team testers.
    CloudObjects,

    /// If `true`, fetch updated Warp channel versions from the Warp server endpoint instead of
    /// from GCP directly.
    FetchChannelVersionsFromWarpServer,

    /// Does grid storage go forwards or backwards
    SequentialStorage,

    /// If set, generators are executed in-band in all SSH sessions.
    InBandGeneratorsForSSH,

    /// If set, generators are executed using cmd.exe on Windows.
    RunGeneratorsWithCmdExe,

    /// Gates a bindable keyboard action for accepting command corrections.
    CommandCorrectionKey,

    /// If `true`, the "Show Initialization Block" menu item is added to the Blocks menu in the Mac
    /// menu bar.
    ToggleBootstrapBlock,

    /// A runtime flag to enable the creation of shared sessions.
    ///
    /// It is enabled if the logged in user is part of a paying team
    /// or part of the allowlist (via [`ServerExperiment::SessionSharingExperiment`]).
    ///
    /// We also use [`ServerExperiment::SessionSharingControl`] as a
    /// killswitch for abuse prevention.
    CreatingSharedSessions,

    /// Enables the joining / viewing of shared sessions (_not_ creation).
    ViewingSharedSessions,

    /// Enabling context chips functionality for prompt
    ContextChips,

    /// Ligature Support in the Editor and Grid
    Ligatures,

    /// When enabled, the `History` rule from the command_corrections crate
    /// will be enabled. When the `History` rule is enabled, the command_corrections
    /// lib will use the user's history as a last-ditch effort to find a reasonable correction.
    CommandCorrectionsHistoryRule,

    /// Used to gate an experiment we're doing on WarpDev ONLY
    /// to get a sense of PTY throughput over time.
    RecordPtyThroughput,

    /// Whether to fetch generic string objects from the server.
    FetchGenericStringObjects,

    /// Enables a setting on Intel Dual-GPU Macs to enable use of the integrated GPU over the
    /// discrete GPU.
    IntegratedGPU,

    /// Warp Agent Mode.
    AgentMode,

    /// Whether the user is part of the Warp Alpha Program (AI Trusted Testers).
    /// This is enabled automatically for local and dev builds.
    /// Collect conversation and input autodetection data for agent mode.
    /// Also collects block data for Next Command, if enabled.
    AgentModeAnalytics,

    /// A setting to enable a traditional completions experience.
    ClassicCompletions,

    /// Force enable classic completions.
    ForceClassicCompletions,

    /// If enabled, autosuggestions are hidden when the tab completions
    /// menu is open (except when using completions-as-you-type).
    RemoveAutosuggestionDuringTabCompletions,

    /// Feature flag for cursor reflow fix (fixes part of the Alacritty resizing logic).
    ResizeFix,

    /// Enable multiselect in Notebooks and Warp Text.
    RichTextMultiselect,

    /// If enabled, the default input mode is set to waterfall for new users.
    DefaultWaterfallMode,

    /// Makes the input editor's prompt selectable.
    SelectablePrompt,

    /// Enables the settings file feature.
    SettingsFile,

    /// Enables rect selection.
    RectSelection,

    /// Adds Alacritty as a supported terminal to import settings from.
    AlacrittySettingsImport,

    /// Enable dynamic enum parameter types for workflow arguments
    DynamicWorkflowEnums,

    /// Enables next action prediction within Warp, powered by AI.
    AgentPredict,

    /// Enables receiving shared Warp Drive objects.
    SharedWithMe,

    /// Enables AI rules for use with Agent Mode.
    AIRules,

    /// Enables the shell selector, allowing us to open a new tab in
    /// a shell other than the default shell.
    ShellSelector,

    /// Enables writing to long-running commands in shared sessions.
    SharedSessionWriteToLongRunningCommands,

    /// Lazily builds scenes at render time instead of eagerly when a view
    /// changes.
    LazySceneBuilding,

    /// Enables support for ACLs in Session Sharing. Should be disabled if the
    /// corresponding `use_acls` flag in the session sharing server is disabled.
    /// https://github.com/warpdotdev/session-sharing-server/blob/b6590ebd0b0e7f6847d6b2228b4e77d63939ce22/server/Cargo.toml#L13
    SessionSharingAcls,

    /// Enables the full-screen "zen mode" setting, where we hide the tab bar if there's only one
    /// tab.
    FullScreenZenMode,

    /// Playground for reducing Warp UI clutter.
    MinimalistUI,

    /// Enables support for using native shell completions to supplement our
    /// completion specs.
    NativeShellCompletions,

    /// Adds avatar to the tab bar.
    AvatarInTabBar,

    /// Adds aliases for executing Warp Drive workflows.
    WorkflowAliases,

    SshDragAndDrop,
    DragTabsToWindows,

    /// Enables the overflow menu on AI blocks.
    AIBlockOverflowMenu,

    /// Maximizes data in flat storage to reduce memory usage.
    MaximizeFlatStorage,

    ImeMarkedText,

    AIGeneratedOnboardingSuggestions,

    /// Enables iTerm image rendering
    ITermImages,

    /// Enables validation of autosuggestions.
    ValidateAutosuggestions,

    /// Enables prompt suggestions sourced via MAA.
    PromptSuggestionsViaMAA,

    /// Enables using `esc` to clear autosuggestions.
    ClearAutosuggestionOnEscape,

    /// If enabled, the default theme is set to Adeberry for new users.
    DefaultAdeberryTheme,

    /// New, less intrusive autoupdate UI.
    AutoupdateUIRevamp,

    /// Enables Kitty image rendering
    KittyImages,

    /// Enables support for Warp Packs.
    WarpPacks,

    /// Enables the revised AI analytics policy banner.
    ///
    /// This does not gate actual collection of data under the new policy.
    GlobalAIAnalyticsBanner,

    /// Enables actual collection of AI analytics data per the revised AI analytics policy.
    GlobalAIAnalyticsCollection,

    /// Enables auto-generated AI memories.
    AIMemories,

    /// Enables the XML output system prompt for the primary (terminal) agent in Agent Mode.
    AgentModePrimaryXML,

    /// Enables the XML output system prompt for the pre-plan agent in Agent Mode.
    AgentModePrePlanXML,

    /// Enables Agent Mode onboarding.
    AgentOnboarding,

    /// Enables suggested rules.
    SuggestedRules,

    /// Forces users to login.
    ForceLogin,

    /// Enables full source code embedding of repos when using codebase context.
    FullSourceCodeEmbedding,

    /// If enabled, command palette searches will use Tantivy search instead of the default fuzzy search.
    UseTantivySearch,

    /// Allows AI to call the grep tool.
    GrepTool,

    /// UNIX shells running "natively" on Windows via MSYS2.
    MSYS2Shells,

    /// Allows AI to call the file retrieval tools.
    FileRetrievalTools,

    /// Reload files in an AI conversation to prevent stale files.
    ReloadStaleConversationFiles,

    /// Retry truncated file edit responses from the coding agent.
    RetryTruncatedCodeResponses,

    UsageBasedPricing,

    /// Enables cross-repo codebase context.
    CrossRepoContext,

    /// Persist codebase indices to disk.
    CodebaseIndexPersistence,

    /// Show speed bump when enabling codebase indexing.
    CodebaseIndexSpeedbump,

    /// Enables the find/replace in code editor
    CodeFindReplace,

    /// Enables file search functionality in command palette
    CommandPaletteFileSearch,

    /// Enables close button on left side of tabs
    TabCloseButtonOnLeft,

    /// Enables AI agent profile settings UI and functionality.
    ///
    /// TODO: When cleaning up this flag, also remove the `show_model_selectors_in_prompt`
    /// setting in [`SessionSettings`] (defined in `app/src/terminal/session_settings.rs`),
    /// as model selectors are always shown when this flag is enabled.
    ProfilesDesignRevamp,

    /// Enables the tabbed file viewer
    TabbedEditorView,

    /// Enables sending telemetry data to a file in addition to the server
    SendTelemetryToFile,

    /// A new first-time user experience which prioritizes choosing a coding repository.
    GetStartedTab,

    /// A context chip that shows when the PWD is inside of a git repository.
    CodeModeChip,

    /// Enables the prompt chip that displays the GitHub PR for the current branch.
    GithubPrPromptChip,

    /// Enables vim keybindings in the code editor.
    VimCodeEditor,

    /// Allows opening file links using the $EDITOR environment variable.
    AllowOpeningFileLinksUsingEditorEnv,

    /// Enables the ability to undo closed panes.
    UndoClosedPanes,

    /// Enables revert button for diff hunks in the gutter.
    RevertDiffHunk,

    /// Enables saving code review pane changes
    CodeReviewSaveChanges,

    /// Enables ignoring input suggestions.
    AllowIgnoringInputSuggestions,

    /// Enables the one-time modal on app startup for existing users for the Code launch.
    CodeLaunchModal,

    /// Enables API key authentication for Agent SDK
    APIKeyAuthentication,

    /// Enables API key management UI in settings
    APIKeyManagement,

    /// Enables discarding per-file and discarding all changes
    DiscardPerFileAndAllChanges,

    /// Enables UI zoom support (scaling the entire UI by a given percentage).
    UIZoom,

    /// Enables find/search in code review pane
    CodeReviewFind,

    /// Enables asynchronous find in terminal, running search on a background thread.
    AsyncFind,

    /// Enables the ambient agents command-line interface.
    AmbientAgentsCommandLine,

    /// Feature flags for the Build Plan Auto Reload experiment.
    BuildPlanAutoReloadBannerToggle,
    BuildPlanAutoReloadPostPurchaseModal,

    /// Enables inline code review functionality
    InlineCodeReview,

    /// Enables cloud environments management via CLI.
    CloudEnvironments,

    /// Enables the local docker sandbox entrypoints in the client.
    LocalDockerSandbox,

    /// Enables the provider command for linking third-party services.
    ProviderCommand,

    /// Enables the integration command for managing agent integrations.
    IntegrationCommand,

    /// Enables the artifact command for uploading and downloading CLI artifacts.
    ArtifactCommand,

    /// Groups MCP tools and resources by their originating server when sending context to the AI backend.
    MCPGroupedServerContext,

    /// Enables rendering of images in markdown files and AI responses.
    MarkdownImages,
    /// Enables rendering Mermaid diagrams in markdown notebooks.
    MarkdownMermaid,
    /// Enables editable Mermaid diagrams to behave atomically in notebook and plan editors.
    EditableMarkdownMermaid,

    /// Enables rendering markdown tables in notebooks.
    MarkdownTables,

    /// Enables v2 of the context window usage UI.
    ContextWindowUsageV2,

    /// Enables scheduled ambient agents.
    ScheduledAmbientAgents,

    AgentView,

    /// Enables the inline history menu for quickly accessing previous commands and conversations.
    InlineHistoryMenu,

    /// Enables the inline repo switcher menu for switching between indexed repos.
    InlineRepoMenu,

    /// Enables host selection in cloud mode.
    CloudModeHostSelector,

    /// Enables Warp Managed Secrets functionality.
    WarpManagedSecrets,

    /// Enables computer use functionality in local clients.
    LocalComputerUse,

    /// Enables cloud conversation loading via the CLI --conversation flag.
    CloudConversations,

    /// Enables configuring header toolbar item order, side placement, and visibility.
    ConfigurableToolbar,

    /// Enables pluggable notifications via OSC 9 and OSC 777 escape sequences.
    /// External programs can trigger system and in-app notifications.
    PluggableNotifications,

    /// When enabled, we expose LSP as a tool to the agent
    LSPAsATool,

    /// Enables auto-syncing ambient plans to Warp Drive.
    SyncAmbientPlans,
    /// Enables Oz identity federation commands.
    OzIdentityFederation,

    /// Gates populating/reading oz updates from channel versions in the changelog model.
    OzChangelogUpdates,

    /// Updated tab styling (background colors, border, close button positioning, margins).
    NewTabStyling,

    /// Enables incremental (diff-based) buffer updates for auto-reload instead of full replace.
    IncrementalAutoReload,

    /// Enables scroll position preservation in the code review pane when file
    /// content changes via auto-reload.
    CodeReviewScrollPreservation,

    /// Re-enables local Claude Code and Codex child harnesses in orchestration
    /// flows while the default behavior temporarily keeps them disabled.
    LocalClaudeCodexChildHarnesses,

    /// Gates client-side support for the `orchestrate` tool, which batches
    /// multiple child agents into a single tool call with an inline
    /// confirmation card. When enabled, the client advertises
    /// `RequestSettings.SupportsOrchestrate = true` and the server's
    /// orchestrate tool replaces `start_agent` / `start_agent_v2` for
    /// orchestration-capable conversations. Layered on top of
    /// `OrchestrationV2`; has no effect when v2 is off.
    RunAgentsTool,

    /// Enables Kitty keyboard protocol support (CSI u encoding, progressive enhancement).
    KittyKeyboardProtocol,

    /// Enables header rows on all inline menus (label, tabs, resize handle).
    InlineMenuHeaders,

    /// Enables associating a tab color with a directory so tabs automatically
    /// adopt the configured color when their working directory matches.
    DirectoryTabColors,

    /// Enables the new settings to control visibility of Warp Drive, Code Review Panel,
    /// and Project Explorer & Global Search features.
    OpenWarpNewSettingsModes,

    /// Enables vertical tab layout as an alternative to the horizontal tab bar.
    VerticalTabs,

    /// Enables the `--harness` flag for `oz agent run`, allowing external agent
    /// CLIs (e.g. `claude`) to execute prompts instead of Warp's agent harness.
    AgentHarness,

    /// When enabled, the "Skip for now" login flow does not create a Firebase
    /// anonymous user. The user remains fully logged out (no credentials) and
    /// login-gated features are disabled until they sign in.
    SkipFirebaseAnonymousUser,

    /// Enables tab configs — user-definable TOML templates for launching custom tab layouts.
    TabConfigs,

    /// Enables Warp local control through the standalone warpctrl CLI.
    WarpControlCli,

    /// Replaces the in-block warpification banner with a warpify footer.
    WarpifyFooter,

    /// Enables conversation retrieval via the CLI (oz run conversation get, oz run get --conversation).
    ConversationApi,

    /// Enables commit, push, and create-PR actions in the code review panel.
    GitOperationsInCodeReview,

    /// Gates the remote control chip and `/remote-control` slash command in the CLI agent footer.
    HOARemoteControl,

    /// Gates the new SSH remote server flow that installs and connects to a
    /// persistent binary on the remote machine instead of using ControlMaster
    /// for command execution.
    SshRemoteServer,

    /// Enables summary mode in vertical tabs, showing condensed tab summaries
    /// instead of individual pane rows.
    VerticalTabsSummaryMode,

    /// Gates the v2 billing and usage page redesign.
    BillingAndUsagePageV2,

    /// Enables the code review view for remote sessions.
    RemoteCodeReview,

    /// Gates the Grouped Tabs feature.
    GroupedTabs,

    /// Gates the Pinned Tabs feature, which lets users pin individual tabs
    /// and whole tab groups so they stay at the front of the tab list and
    /// are protected from reordering.
    PinnedTabs,
}

static FLAG_STATES: [AtomicBool; cardinality::<FeatureFlag>()] =
    [const { AtomicBool::new(false) }; { cardinality::<FeatureFlag>() }];

/// This map is populated by UserPreferences, which take precedence
/// over the global feature flag state.
static USER_PREFERENCE_MAP: [AtomicTriState; cardinality::<FeatureFlag>()] =
    [const { AtomicTriState::new() }; { cardinality::<FeatureFlag>() }];

/// Flag for whether or not feature flags have been globally initialized. Outside
/// of tests, this ensures that feature flags are only used after they're set
/// up by the app's `run_internal` function.
#[cfg(debug_assertions)]
static FEATURES_INITIALIZED: AtomicBool = AtomicBool::new(false);

/// Features used in debugging.
pub const DEBUG_FLAGS: &[FeatureFlag] = &[FeatureFlag::DebugMode, FeatureFlag::RuntimeFeatureFlags];
/// Features enabled only for the WarpLocal developer build.
pub const LOCAL_FLAGS: &[FeatureFlag] = &[FeatureFlag::LocalClaudeCodexChildHarnesses];

/// Features enabled for the development team.  The expectation is that, over
/// time, these will move on to PREVIEW_FLAGS before being launched.
pub const DOGFOOD_FLAGS: &[FeatureFlag] = &[
    FeatureFlag::LogExpensiveFramesInSentry,
    FeatureFlag::ToggleBootstrapBlock,
    FeatureFlag::CreatingSharedSessions,
    FeatureFlag::RemoveAutosuggestionDuringTabCompletions,
    FeatureFlag::ResizeFix,
    FeatureFlag::AgentModeAnalytics,
    FeatureFlag::LazySceneBuilding,
    FeatureFlag::SshDragAndDrop,
    FeatureFlag::ImeMarkedText,
    FeatureFlag::MSYS2Shells,
    FeatureFlag::RetryTruncatedCodeResponses,
    FeatureFlag::RunGeneratorsWithCmdExe,
    FeatureFlag::ProviderCommand,
    FeatureFlag::MarkdownImages,
    FeatureFlag::LocalComputerUse,
    // These are enabled via 100% experiment on prod warp-server,
    // but we need to enable here for dogfood builds.
    FeatureFlag::CrossRepoContext,
    FeatureFlag::CodebaseIndexPersistence,
    FeatureFlag::FullSourceCodeEmbedding,
    FeatureFlag::CodebaseIndexSpeedbump,
    // End manually enabled Code features.
    FeatureFlag::EditableMarkdownMermaid,
    FeatureFlag::CodeReviewScrollPreservation,
    FeatureFlag::LocalDockerSandbox,
    #[cfg(not(windows))]
    FeatureFlag::SshRemoteServer,
    FeatureFlag::WarpControlCli,
    FeatureFlag::PinnedTabs,
];

/// Features enabled for feature preview build users (e.g.: Friends of Warp).
/// All PREVIEW_FLAGS are also automatically added to dogfood builds (WarpDev).
pub const PREVIEW_FLAGS: &[FeatureFlag] = &[
    #[cfg(target_os = "macos")]
    FeatureFlag::GroupedTabs,
    FeatureFlag::AsyncFind,
];

/// Features enabled for all release builds (i.e.: everything but WarpLocal).
/// NOTE: if you are promoting a feature from Preview to launch, you'll likely
/// want to enable the feature by default in app/Cargo.toml, rather than add it to RELEASE_FLAGS.
pub const RELEASE_FLAGS: &[FeatureFlag] = &[
    FeatureFlag::Autoupdate,
    FeatureFlag::Changelog,
    FeatureFlag::CrashReporting,
    // Marked text is currently only supported on MacOS.
    #[cfg(target_os = "macos")]
    FeatureFlag::ImeMarkedText,
    // Remote server binary is not yet supported on Windows.
    #[cfg(not(windows))]
    FeatureFlag::SshRemoteServer,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    FeatureFlag::DragTabsToWindows,
];

/// Flags that we want to allow to switch at runtime (assuming RuntimeFeatureFlags is set)
pub const RUNTIME_FEATURE_FLAGS: &[FeatureFlag] = &[FeatureFlag::LocalClaudeCodexChildHarnesses];

impl FeatureFlag {
    pub fn is_enabled(&self) -> bool {
        #[cfg(all(debug_assertions, not(feature = "test-util")))]
        {
            use std::sync::atomic::Ordering;
            assert!(
                FEATURES_INITIALIZED.load(Ordering::Relaxed),
                "Tried to check FeatureFlag::{self:?} before feature flags were initialized"
            );
        }

        overrides::get_override(*self)
            .or(USER_PREFERENCE_MAP[*self as usize].get())
            .or(Some(FLAG_STATES[*self as usize].load(Ordering::Relaxed)))
            .unwrap_or(false)
    }

    #[allow(dead_code)]
    pub fn set_enabled(self, enabled: bool) {
        // Allow calling this in integration tests because we sometimes use it in the app
        // during flows that integration tests cover.
        if cfg!(test) && cfg!(not(feature = "integration_tests")) {
            panic!(
                "Tried to globally enable {self:?} in a test. Use FeatureFlag::{self:?}.override_enabled instead"
            );
        }
        FLAG_STATES[self as usize].store(enabled, Ordering::Relaxed);
    }

    /// Sets a user preference for this flag. User preferences take precedence
    /// over the global feature flag state, and can be used to allow explicit opt-in
    /// and explicit opt-out behavior.
    pub fn set_user_preference(self, enabled: bool) {
        USER_PREFERENCE_MAP[self as usize].set(enabled);
    }

    /// Sets a thread-local test override for this flag. The override lasts
    /// until the returned guard is dropped.
    ///
    /// **Warning**: overrides do not work for tests of multi-threaded code. If
    /// you need to test multi-threaded code that's behind a feature flag, you'll
    /// need to set an override in _each_ thread.
    ///
    /// Tests should create overrides early on and allow them to be
    /// dropped automatically when they finish. This keeps overrides scoped to
    /// the duration of the test, since Rust doesn't have test lifecycle hooks.
    #[cfg(feature = "test-util")]
    pub fn override_enabled(self, enabled: bool) -> overrides::OverrideGuard {
        overrides::override_flag(self, enabled)
    }

    pub fn flag_description(&self) -> Option<&'static str> {
        use FeatureFlag::*;

        // Note: many feature flags are purposefully omitted from this list, in order to avoid blowing up
        // the Preview changelog. Features below which are enabled for Preview via PREVIEW_FLAGS, will be added to the changelog.
        // Features which are added to Stable should ideally have their feature flag removed entirely, but at the
        // very least, the feature flag should be removed from the Preview changelog by removing it from PREVIEW_FLAGS.
        // ** ONLY Preview-exclusive features should be added to this list! **
        match self {
            CodeReviewFind => Some("Enables the find bar in the code review pane."),
            CloudEnvironments => {
                Some("Enables creating and managing Warp Environments via the CLI.")
            }
            MarkdownTables => {
                Some("Enables rendering and interaction support for markdown tables in notebooks.")
            }
            SettingsFile => Some(
                "Enables configuring Warp via a user-editable `settings.toml` file, with hot reload and error reporting for invalid values.",
            ),
            GitOperationsInCodeReview => Some(
                "Enables commit, push, and create-PR actions directly from the code review panel.",
            ),
            GroupedTabs => Some("Enables organizing tabs into named, collapsible groups."),
            AsyncFind => Some(
                "Runs terminal find on a background thread to keep the UI responsive while searching large outputs.",
            ),
            _ => None,
        }
    }
}

/// Marks that feature flags have been globally initialized.
pub fn mark_initialized() {
    #[cfg(debug_assertions)]
    FEATURES_INITIALIZED.store(true, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(not(feature = "test-util"))]
mod overrides {
    #[inline(always)]
    pub fn get_override(_flag: super::FeatureFlag) -> Option<bool> {
        None
    }
}

/// Thread-local feature flag overrides for unit tests. For isolation, tests
/// should use overrides instead of globally modifying flags with [`super::FeatureFlag::set_enabled`].
#[cfg(feature = "test-util")]
mod overrides {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use super::FeatureFlag;

    thread_local! {
        static FLAG_OVERRIDES: RefCell<HashMap<FeatureFlag,bool>> = RefCell::new(HashMap::new());
    }

    /// RAII guard to set feature flag overrides in tests. When the guard is
    /// dropped, it reverts to the global flag state.
    #[must_use = "if unused the override will be immediately cleared"]
    pub struct OverrideGuard {
        flag: FeatureFlag,
    }

    /// Gets the overridden state for a flag, if set.
    pub fn get_override(flag: FeatureFlag) -> Option<bool> {
        FLAG_OVERRIDES.with(|overrides| overrides.borrow().get(&flag).copied())
    }

    /// Gets the set of overridden flags.
    pub fn get_overrides() -> HashMap<FeatureFlag, bool> {
        FLAG_OVERRIDES.with(|overrides| overrides.borrow().clone())
    }

    /// Applies a set of overrides.
    ///
    /// This is intended to be used with [`get_overrides`] to apply a set of
    /// existing overrides to a newly-spawned thread.  If you are trying to
    /// override a single feature flag, use [`FeatureFlag::override_enabled`]
    /// instead.
    pub fn set_overrides(new_overrides: HashMap<FeatureFlag, bool>) {
        FLAG_OVERRIDES.with(|overrides| *overrides.borrow_mut() = new_overrides);
    }

    /// Set a thread-local override for a flag.
    pub fn override_flag(flag: FeatureFlag, enabled: bool) -> OverrideGuard {
        set_override(flag, enabled);
        OverrideGuard { flag }
    }

    fn set_override(flag: FeatureFlag, enabled: bool) {
        FLAG_OVERRIDES.with(|overrides| {
            let previous = overrides.borrow_mut().insert(flag, enabled);
            // We could support nested overrides, but it requires some care around
            // out-of-order drops - if overrides are set and then cleared out of
            // order, what should the state after each drop be?
            if previous.is_some() {
                panic!("Multiple overrides set for {flag:?}");
            }
        });
    }

    fn clear_override(flag: FeatureFlag) {
        FLAG_OVERRIDES.with(|overrides| {
            let previous = overrides.borrow_mut().remove(&flag);
            if previous.is_none() {
                panic!("Cleared override for {flag:?}, but none was set");
            }
        });
    }

    impl Drop for OverrideGuard {
        fn drop(&mut self) {
            clear_override(self.flag);
        }
    }
}

/// An atomic tri-state value.
///
/// This is initially unset, and can be set to a true or false value.
///
/// Writes and reads use [`Ordering::Relaxed`], so should not be used for
/// synchronization.
struct AtomicTriState(AtomicU8);

impl AtomicTriState {
    const fn new() -> Self {
        Self(AtomicU8::new(TriState::Unset as u8))
    }

    fn get(&self) -> Option<bool> {
        TriState::from(self.0.load(Ordering::Relaxed)).into()
    }

    fn set(&self, value: bool) {
        self.0.store(TriState::from(value) as u8, Ordering::Relaxed);
    }
}

/// A simple enum representing a tristate, to be used as the backing type
/// for [`AtomicTriState`].
enum TriState {
    Unset = 0,
    False = 1,
    True = 2,
}

impl From<bool> for TriState {
    fn from(value: bool) -> Self {
        if value {
            TriState::True
        } else {
            TriState::False
        }
    }
}

impl From<u8> for TriState {
    fn from(value: u8) -> Self {
        match value {
            0 => TriState::Unset,
            1 => TriState::False,
            2 => TriState::True,
            _ => unreachable!(),
        }
    }
}

impl From<TriState> for Option<bool> {
    fn from(value: TriState) -> Self {
        match value {
            TriState::Unset => None,
            TriState::False => Some(false),
            TriState::True => Some(true),
        }
    }
}

#[cfg(test)]
#[path = "features_tests.rs"]
mod tests;
