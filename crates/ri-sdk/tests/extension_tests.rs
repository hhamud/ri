//! Tests for simplified Extension trait

use async_trait::async_trait;
use ri_sdk::extension::*;
use ri_sdk::registry::ToolRegistry;

#[test]
fn test_tool_result_success() {
    let result = ToolResult::success("output");
    assert!(result.is_success());
    assert_eq!(result.output, "output");
    assert!(result.error_message().is_none());
}

#[test]
fn test_tool_result_error() {
    let result = ToolResult::error("error message");
    assert!(!result.is_success());
    assert_eq!(result.error_message(), Some("error message"));
    assert!(result.output.is_empty());
}

#[test]
fn test_tool_context_default() {
    let ctx = ToolContext::default();
    assert!(!ctx.working_dir.as_os_str().is_empty());
    assert!(ctx.env.is_empty());
    assert_eq!(ctx.timeout_secs, 30);
}

#[test]
fn test_registry_basics() {
    let mut registry = ToolRegistry::new();
    assert_eq!(registry.count(), 0);

    let ext = TestExtension;
    let result = registry.register(Box::new(ext));
    assert!(result.is_ok());
    assert_eq!(registry.count(), 1);
    assert!(registry.has("test"));
}

#[test]
fn test_registry_duplicate() {
    let mut registry = ToolRegistry::new();
    assert!(registry.register(Box::new(TestExtension)).is_ok());
    assert!(registry.register(Box::new(TestExtension)).is_err());
}

#[test]
fn test_registry_get() {
    let mut registry = ToolRegistry::new();
    registry.register(Box::new(TestExtension)).unwrap();

    let ext = registry.get("test");
    assert!(ext.is_some());
    assert_eq!(ext.unwrap().name(), "test");
}

#[test]
fn test_registry_manifests() {
    let mut registry = ToolRegistry::new();
    registry.register(Box::new(TestExtension)).unwrap();

    let manifests = registry.manifests();
    assert_eq!(manifests.len(), 1);
    assert_eq!(manifests[0].name, "test");
}

#[test]
fn test_registry_with_extensions() {
    let extensions: Vec<BoxedExtension> = vec![Box::new(TestExtension)];
    let registry = ToolRegistry::with_extensions(extensions).unwrap();

    assert_eq!(registry.count(), 1);
    assert!(registry.has("test"));
}

// ==================== Test Extension ====================

struct TestExtension;

#[async_trait]
impl Extension for TestExtension {
    fn name(&self) -> &str {
        "test"
    }

    fn manifest(&self) -> ToolManifest {
        ToolManifest {
            name: "test".to_string(),
            description: "A simple test extension".to_string(),
            parameters: Default::default(),
        }
    }

    fn is_available(&self) -> bool {
        true
    }

    async fn execute(&self, args: ToolArguments, _ctx: &ToolContext) -> anyhow::Result<ToolResult> {
        #[derive(serde::Deserialize)]
        struct EchoArgs {
            message: Option<String>,
        }
        let args: EchoArgs = serde_json::from_str(args.as_str())?;
        let message = args.message.as_deref().unwrap_or("no message");
        Ok(ToolResult::success(format!("echo: {}", message)))
    }
}

#[tokio::test]
async fn test_extension_execute() {
    let ext = TestExtension;
    let ctx = ToolContext::default();

    let result = ext
        .execute(
            ri_sdk::extension::ToolArguments::new(r#"{"message":"hello"}"#),
            &ctx,
        )
        .await
        .unwrap();
    assert!(result.is_success());
    assert_eq!(result.output, "echo: hello");
}
