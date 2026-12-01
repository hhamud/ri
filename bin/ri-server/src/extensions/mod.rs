//! Built-in extensions for ri.
//!
//! Bash-first design (docs/plans/ri-bash-first.md): the general-purpose
//! surface is the caged `bash` tool; everything else is a gateway-backed
//! service (artifact storage, browser panels). The old
//! per-purpose extensions (read/write/edit/find/ls/search/web_*/pdf_*/
//! ocr/github/fastmail/...) were deleted — the model reaches the same
//! capabilities through bash + uv/uvx.
//!
//! `web_search` is the one deliberate exception. A hosted search API needs a
//! billing credential, and a bash-first surface would have to hand that
//! credential to the caged session. Keeping the call behind an extension holds
//! the key in the server process instead.

pub mod bash;
pub mod browser;
pub(crate) mod contained;
pub mod execution_plan;
pub mod fs_tools;
pub mod serper;
pub mod subagents;
pub mod web_fetch;

use ri_sdk::error::RiError;
use ri_sdk::extension::BoxedExtension;
use ri_sdk::registry::ToolRegistry;

/// Get all default extensions.
///
/// Built-in surface: caged `bash`, persistent-worker native file/search tools
/// (`read`, `write`, `edit`, `find`, `grep`), and `execution_plan`.
pub fn default_extensions() -> Vec<BoxedExtension> {
    let coordinator = std::sync::Arc::new(crate::cage::CageCoordinator::new(
        crate::cage::CageConfig::default(),
    ));
    default_extensions_with_cage(coordinator)
}

pub fn default_extensions_with_cage(
    coordinator: std::sync::Arc<crate::cage::CageCoordinator>,
) -> Vec<BoxedExtension> {
    let extensions: Vec<BoxedExtension> = vec![
        Box::new(fs_tools::ReadExtension::with_coordinator(
            coordinator.clone(),
        )),
        Box::new(fs_tools::EditExtension::with_coordinator(
            coordinator.clone(),
        )),
        Box::new(fs_tools::WriteExtension::with_coordinator(
            coordinator.clone(),
        )),
        Box::new(fs_tools::FindExtension::with_coordinator(
            coordinator.clone(),
        )),
        Box::new(fs_tools::GrepExtension::with_coordinator(
            coordinator.clone(),
        )),
        Box::new(bash::BashExtension::with_coordinator(coordinator)),
        Box::new(execution_plan::ExecutionPlanExtension),
    ];

    // Filter to only available extensions
    extensions
        .into_iter()
        .filter(|e| e.is_available())
        .collect()
}

/// Create a registry with all default extensions
pub fn default_registry() -> Result<ToolRegistry, RiError> {
    ToolRegistry::with_extensions(default_extensions())
}

pub fn default_registry_with_cage(
    coordinator: std::sync::Arc<crate::cage::CageCoordinator>,
) -> Result<ToolRegistry, RiError> {
    ToolRegistry::with_extensions(default_extensions_with_cage(coordinator))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_extension_set_includes_execution_progress() {
        let extensions = default_extensions();
        let names: Vec<String> = extensions.iter().map(|e| e.name().to_string()).collect();
        let survivors = [
            "read",
            "edit",
            "write",
            "find",
            "grep",
            "bash",
            "execution_plan",
        ];
        assert!(
            names.iter().all(|n| survivors.contains(&n.as_str())),
            "unexpected tool registered: {names:?}"
        );
        if crate::cage::cage_available() {
            for expected in ["read", "edit", "write", "find", "grep", "bash"] {
                assert!(
                    names.contains(&expected.to_string()),
                    "{expected} must be registered when cage backend is live. Available: {names:?}"
                );
            }
        }
    }

    #[test]
    fn every_default_tool_schema_root_is_an_object() {
        // Providers reject the whole request when `function.parameters` is not
        // rooted in `type: "object"` (an enum-rooted `schema_for!` yields a bare
        // `oneOf`). Tools registered outside this default set assert the same
        // contract in their own tests.
        for extension in default_extensions() {
            let manifest = extension.manifest();
            let root = serde_json::to_value(&manifest.parameters).unwrap();
            assert_eq!(
                root["type"], "object",
                "{} would be rejected by providers: {root}",
                manifest.name
            );
        }
    }

    #[test]
    fn purge_deleted_tool_names_are_gone() {
        let extensions = default_extensions();
        let names: Vec<_> = extensions.iter().map(|e| e.name().to_string()).collect();
        for banned in [
            "ls",
            "search",
            "read_docx",
            "inspect_pdf",
            "extract_pdf",
            "extract_pdf_images",
            "fill_pdf",
            "ocr",
            "context_7",
            "fetch_webpage",
            "fetch_webpages",
            "github",
            "fastmail",
            "restart_server",
            "tool_info",
            "network_policy",
            "workspace_policy",
            "kanban",
            "artifact",
            "web_panel",
            "python",
        ] {
            assert!(
                !names.contains(&banned.to_string()),
                "purged tool {banned} must not be registered. Available: {:?}",
                names
            );
        }
    }
}
