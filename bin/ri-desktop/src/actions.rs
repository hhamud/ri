//! Every `gpui::Action` this crate binds.
//!
//! Actions live in one module because `#[derive(Action)]` (which `actions!`
//! expands to) implements `fn build(value: serde_json::Value)` — the signature is
//! part of gpui's `Action` trait, so each expansion names a JSON value no matter
//! what we write. Keeping the declarations together confines that unavoidable
//! mention to one place; everywhere else the repository's ban on
//! `serde_json::Value` still holds.
#![allow(clippy::disallowed_types)]

use gpui::actions;

actions!(
    ri_desktop,
    [
        Quit,
        NewSession,
        ToggleTheme,
        /// Step the frost ladder. Reaches Off in three presses.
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
        /// Rescan the skill directories while the `/skills` picker is open.
        RefreshSkills,
        /// Fold or unfold the execution checklist that sits above the composer.
        ToggleChecklist,
        /// Open the session search dialog.
        OpenSearch,
        /// Save the settings section on screen.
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
