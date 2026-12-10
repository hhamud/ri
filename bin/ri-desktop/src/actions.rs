#![expect(
    clippy::disallowed_types,
    reason = "gpui's actions! macro derives every action through serde_json::Value; the type comes from the macro body, not from this file"
)]

use gpui::actions;

actions!(
    ri_desktop,
    [
        Quit,
        NewSession,
        ToggleTheme,
        CycleFrost,
        OpenSettings,
        OpenFiles,
        OpenUsage,
        OpenLimits,
        ToggleSessions,
        Interrupt,
        ExportSession,
        SendPrompt,
        QueueFollowUp,
        InsertNewline,
        ClosePanel,
        ToggleBrowser,
        ToggleArtifact,
        TogglePdf,
        RefreshSkills,
        ToggleChecklist,
        OpenSearch,
        SaveSettings,
    ]
);

actions!(
    transcript_text,
    [
        CopyTranscript,
        PasteToComposer,
        ScrollPageUp,
        ScrollPageDown,
        ScrollToTop,
        ScrollToBottom,
    ]
);

actions!(
    composer_input,
    [
        InputBackspace,
        InputDelete,
        InputLeft,
        InputRight,
        InputSelectLeft,
        InputSelectRight,
        InputSelectAll,
        InputHome,
        InputEnd,
        InputUp,
        InputDown,
        InputSelectUp,
        InputSelectDown,
        InputPaste,
        InputCut,
        InputCopy,
    ]
);
