use crate::error::{new_error, RiError, RiResult};
use crate::extension::{BoxedExtension, Extension, ToolContext, ToolManifest, ToolResult};
use std::collections::HashMap;

pub struct ToolRegistry {
    extensions: HashMap<String, BoxedExtension>,
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self {
            extensions: HashMap::new(),
        }
    }

    pub fn register(&mut self, extension: BoxedExtension) -> RiResult<()> {
        let name = extension.name().to_string();

        if self.extensions.contains_key(&name) {
            return Err(new_error(format!(
                "Extension '{}' already registered",
                name
            )));
        }

        self.extensions.insert(name, extension);
        Ok(())
    }

    pub fn get(&self, name: &str) -> Option<&dyn Extension> {
        self.extensions.get(name).map(|e| e.as_ref())
    }

    pub fn has(&self, name: &str) -> bool {
        self.extensions.contains_key(name)
    }

    pub fn names(&self) -> Vec<&str> {
        self.extensions.keys().map(|k| k.as_str()).collect()
    }

    pub fn all_names(&self) -> Vec<String> {
        let names: Vec<String> = self.extensions.keys().cloned().collect();
        names
    }

    pub fn manifests(&self) -> Vec<ToolManifest> {
        let out: Vec<ToolManifest> = self
            .extensions
            .values()
            .filter(|e| e.is_available())
            .map(|e| e.manifest())
            .collect();
        out
    }

    pub fn count(&self) -> usize {
        self.extensions.len()
    }

    pub async fn execute(
        &self,
        name: &str,
        args: impl Into<crate::extension::ToolArguments>,
        ctx: &ToolContext,
    ) -> anyhow::Result<ToolResult> {
        let ext = self
            .extensions
            .get(name)
            .ok_or_else(|| anyhow::anyhow!("Extension '{}' not found", name))?;

        ext.execute(args.into(), ctx).await
    }

    pub fn with_extensions(extensions: Vec<BoxedExtension>) -> Result<Self, RiError> {
        let mut registry = Self::new();
        for ext in extensions {
            registry.register(ext)?;
        }
        Ok(registry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;

    struct TestExtension;

    #[async_trait]
    impl Extension for TestExtension {
        fn name(&self) -> &str {
            "test"
        }

        fn manifest(&self) -> ToolManifest {
            ToolManifest {
                name: "test".to_string(),
                description: "A test extension".to_string(),
                parameters: Default::default(),
            }
        }

        fn is_available(&self) -> bool {
            true
        }

        async fn execute(
            &self,
            _args: crate::extension::ToolArguments,
            _ctx: &ToolContext,
        ) -> anyhow::Result<ToolResult> {
            Ok(ToolResult::success("ok"))
        }
    }

    #[test]
    fn test_registry_register() {
        let mut registry = ToolRegistry::new();
        let ext = Box::new(TestExtension);

        assert!(registry.register(ext).is_ok());
        assert_eq!(registry.count(), 1);
        assert!(registry.has("test"));
    }

    #[test]
    fn test_registry_duplicate() {
        let mut registry = ToolRegistry::new();
        let ext1 = Box::new(TestExtension);
        let ext2 = Box::new(TestExtension);

        assert!(registry.register(ext1).is_ok());
        assert!(registry.register(ext2).is_err());
    }

    #[test]
    fn test_registry_get() {
        let mut registry = ToolRegistry::new();
        let ext = Box::new(TestExtension);
        registry.register(ext).unwrap();

        let retrieved = registry.get("test");
        assert!(retrieved.is_some());
        assert_eq!(retrieved.unwrap().name(), "test");
    }

    #[test]
    fn test_registry_openai_tools() {
        let mut registry = ToolRegistry::new();
        let ext = Box::new(TestExtension);
        registry.register(ext).unwrap();

        let manifests = registry.manifests();
        assert_eq!(manifests.len(), 1);
    }

    #[test]
    fn test_registry_with_extensions() {
        let extensions: Vec<BoxedExtension> = vec![Box::new(TestExtension)];
        let registry = ToolRegistry::with_extensions(extensions).unwrap();

        assert_eq!(registry.count(), 1);
        assert!(registry.has("test"));
    }
}
