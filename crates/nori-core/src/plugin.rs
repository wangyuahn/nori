use std::{collections::BTreeMap, sync::Arc};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{CoreError, CoreResult, Hook, ModelTool, PromptSection, SkillSpec, Tool};

/// Tools registered by the core itself. Any plugin with the default priority replaces them by name.
pub const BUILTIN_PRIORITY: i32 = -1000;

/// A plugin-owned conversation. Shared tools are opt-in, private tools stay private.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatProfile {
    #[serde(default)]
    pub independent_model: bool,
    #[serde(default)]
    pub inherit_tools: bool,
    pub label: String,
    pub system: String,
    #[serde(default)]
    pub default: bool,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub choices: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginManifest {
    pub id: String,
    pub version: String,
    pub display_name: String,
    pub description: String,
    /// Higher wins when two tools share a name. Defaults to 0, above the built-in tools.
    #[serde(default)]
    pub priority: i32,
    /// Deliver this plugin's hooks to every profile's sessions, not just its own profile.
    #[serde(default)]
    pub hooks_global: bool,
}

/// A bundle of tools and hooks. Plugins do not own the loop; they extend and override parts of it.
#[async_trait]
pub trait Plugin: Send + Sync {
    fn manifest(&self) -> PluginManifest;
    fn model_provider(&self) -> Option<Arc<dyn crate::ModelProvider>> {
        None
    }
    fn profile(&self) -> Option<ChatProfile> {
        None
    }
    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        Vec::new()
    }
    fn hooks(&self) -> Vec<Arc<dyn Hook>> {
        Vec::new()
    }
    /// Named pieces this plugin adds to the system prompt.
    fn prompts(&self) -> Vec<PromptSection> {
        Vec::new()
    }
    /// Skills this plugin provides. Local ids without `:` are prefixed with the plugin id.
    fn skills(&self) -> Vec<SkillSpec> {
        Vec::new()
    }
    /// Custom request from the bridge or UI (`method: "plugin_api"` in the process protocol).
    async fn call(&self, _method: &str, _params: Value) -> CoreResult<Value> {
        Err(CoreError::Plugin("plugin does not handle custom calls".into()))
    }
    /// The plugin is being removed from the registry: release what it holds.
    fn on_unload(&self) {}
}

struct PluginEntry {
    manifest: PluginManifest,
    enabled: bool,
    hooks: Vec<Arc<dyn Hook>>,
    plugin: Arc<dyn Plugin>,
}

#[derive(Clone)]
struct ToolEntry {
    plugin_id: String,
    priority: i32,
    tool: Arc<dyn Tool>,
}

#[derive(Default)]
pub struct PluginRegistry {
    entries: BTreeMap<String, PluginEntry>,
    tools: BTreeMap<String, ToolEntry>,
}

impl PluginRegistry {
    /// Enabled plugin instance by id.
    pub fn plugin(&self, id: &str) -> Option<Arc<dyn Plugin>> {
        self.entries
            .get(id)
            .filter(|entry| entry.enabled)
            .map(|entry| entry.plugin.clone())
    }

    pub fn model_providers(&self) -> BTreeMap<String, Arc<dyn crate::ModelProvider>> {
        self.entries
            .iter()
            .filter(|(_, e)| e.enabled)
            .filter_map(|(id, e)| Some((id.clone(), e.plugin.model_provider()?)))
            .collect()
    }
    pub fn profiles(&self) -> BTreeMap<String, ChatProfile> {
        self.entries
            .iter()
            .filter(|(_, entry)| entry.enabled)
            .filter_map(|(id, entry)| Some((id.clone(), entry.plugin.profile()?)))
            .collect()
    }

    pub fn allowed(&self, name: &str, profile: Option<&str>) -> bool {
        let Some(entry) = self.tools.get(name) else {
            return false;
        };
        let owner = &entry.plugin_id;
        let shared = self
            .entries
            .get(owner)
            .is_none_or(|e| e.enabled && e.plugin.profile().is_none());
        let Some(id) = profile else {
            return shared;
        };
        self.entries
            .get(id)
            .filter(|e| e.enabled)
            .and_then(|e| e.plugin.profile())
            .is_some_and(|p| id == owner || (p.inherit_tools && shared))
    }

    pub fn hooks_for(&self, profile: Option<&str>) -> Vec<Arc<dyn Hook>> {
        self.entries
            .iter()
            .filter(|(id, e)| {
                e.enabled && (e.manifest.hooks_global || e.plugin.profile().is_none() || Some(id.as_str()) == profile)
            })
            .flat_map(|(_, e)| e.hooks.iter().cloned())
            .collect()
    }
    pub fn register(&mut self, plugin: Arc<dyn Plugin>) -> CoreResult<()> {
        let manifest = plugin.manifest();
        validate_plugin_id(&manifest.id)?;
        if self.entries.contains_key(&manifest.id) {
            return Err(CoreError::Plugin(format!(
                "plugin `{}` is already registered",
                manifest.id
            )));
        }
        let mut seen = Vec::new();
        for tool in plugin.tools() {
            let name = tool.name().to_owned();
            if name.trim().is_empty() || seen.contains(&name) {
                return Err(CoreError::Plugin(format!(
                    "plugin `{}` has an empty or duplicate tool name `{name}`",
                    manifest.id
                )));
            }
            seen.push(name);
        }
        for tool in plugin.tools() {
            self.register_tool(&manifest.id, manifest.priority, tool)?;
        }
        self.entries.insert(
            manifest.id.clone(),
            PluginEntry {
                manifest,
                enabled: true,
                hooks: plugin.hooks(),
                plugin,
            },
        );
        Ok(())
    }

    /// Register a plugin in place of one with the same id. The old one is unloaded only after the
    /// replacement is registered; on failure the registry is restored to its previous state.
    pub fn replace(&mut self, plugin: Arc<dyn Plugin>) -> CoreResult<()> {
        let id = plugin.manifest().id;
        let tools_snapshot = self.tools.clone();
        let old_entry = self.entries.remove(&id);
        self.tools.retain(|_, tool| tool.plugin_id != id);
        if let Err(error) = self.register(plugin) {
            self.tools = tools_snapshot;
            self.entries.remove(&id);
            if let Some(entry) = old_entry {
                self.entries.insert(id, entry);
            }
            return Err(error);
        }
        if let Some(entry) = old_entry {
            entry.plugin.on_unload();
        }
        Ok(())
    }

    pub fn unregister(&mut self, plugin_id: &str) {
        if let Some(entry) = self.entries.remove(plugin_id) {
            self.tools.retain(|_, tool| tool.plugin_id != plugin_id);
            entry.plugin.on_unload();
        }
    }

    /// Add one tool. A tool replaces an existing one of the same name when its priority is higher.
    pub fn register_tool(
        &mut self,
        plugin_id: &str,
        priority: i32,
        tool: Arc<dyn Tool>,
    ) -> CoreResult<()> {
        let name = tool.name().to_owned();
        if name.trim().is_empty() {
            return Err(CoreError::Plugin("tool name cannot be empty".into()));
        }
        if let Some(existing) = self.tools.get(&name)
            && priority <= existing.priority
        {
            return Err(CoreError::Plugin(format!(
                "tool `{name}` is already provided by `{}` at priority {}",
                existing.plugin_id, existing.priority
            )));
        }
        self.tools.insert(
            name,
            ToolEntry {
                plugin_id: plugin_id.to_owned(),
                priority,
                tool,
            },
        );
        Ok(())
    }

    pub fn set_enabled(&mut self, plugin_id: &str, enabled: bool) -> CoreResult<()> {
        let entry = self
            .entries
            .get_mut(plugin_id)
            .ok_or_else(|| CoreError::Plugin(format!("plugin `{plugin_id}` is not registered")))?;
        entry.enabled = enabled;
        Ok(())
    }

    pub fn is_enabled(&self, plugin_id: &str) -> Option<bool> {
        self.entries.get(plugin_id).map(|entry| entry.enabled)
    }

    pub fn manifests(&self) -> Vec<PluginManifest> {
        self.entries
            .values()
            .map(|entry| entry.manifest.clone())
            .collect()
    }

    /// Tools of enabled plugins, with the plugin that provides each.
    pub fn tools(&self) -> Vec<(String, Arc<dyn Tool>)> {
        self.tools
            .iter()
            .filter(|(_, entry)| self.is_enabled(&entry.plugin_id).unwrap_or(true))
            .map(|(name, entry)| (name.clone(), entry.tool.clone()))
            .collect()
    }

    pub fn model_tools(&self) -> Vec<ModelTool> {
        self.tools()
            .into_iter()
            .map(|(name, tool)| ModelTool {
                name,
                description: tool.description().to_owned(),
                parameters: tool.parameters(),
            })
            .collect()
    }

    pub fn hooks(&self) -> Vec<Arc<dyn Hook>> {
        self.entries
            .values()
            .filter(|entry| entry.enabled)
            .flat_map(|entry| entry.hooks.iter().cloned())
            .collect()
    }

    /// Prompt sections of enabled plugins with the plugin that provides each, lowest priority
    /// first, then by plugin id and name.
    pub fn prompt_sections(&self) -> Vec<(String, PromptSection)> {
        let mut sections: Vec<(String, PromptSection)> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.enabled)
            .flat_map(|(id, entry)| {
                entry
                    .plugin
                    .prompts()
                    .into_iter()
                    .map(move |section| (id.clone(), section))
            })
            .collect();
        sections
            .sort_by(|a, b| (a.1.priority, &a.0, &a.1.name).cmp(&(b.1.priority, &b.0, &b.1.name)));
        sections
    }

    /// Normalized skills of enabled plugins, paired with their plugin id.
    pub fn skills(&self) -> Vec<(String, SkillSpec)> {
        let mut skills = Vec::new();
        for (id, entry) in self.entries.iter().filter(|(_, entry)| entry.enabled) {
            for spec in entry.plugin.skills() {
                if spec.id.trim().is_empty() {
                    continue;
                }
                skills.push((id.clone(), spec.for_plugin(id)));
            }
        }
        skills
    }

    pub(crate) fn get_tool(&self, name: &str) -> Option<Arc<dyn Tool>> {
        let entry = self.tools.get(name)?;
        self.is_enabled(&entry.plugin_id)
            .unwrap_or(true)
            .then(|| entry.tool.clone())
    }
}

fn validate_plugin_id(id: &str) -> CoreResult<()> {
    let valid = !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
    if valid {
        Ok(())
    } else {
        Err(CoreError::Plugin(format!("invalid plugin id `{id}`")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ToolContext, ToolResult};
    use serde_json::{Value, json};

    struct Named(&'static str);

    #[async_trait]
    impl Tool for Named {
        fn name(&self) -> &str {
            self.0
        }
        fn description(&self) -> &str {
            "test tool"
        }
        fn parameters(&self) -> Value {
            json!({"type": "object"})
        }
        async fn execute(
            &self,
            _context: ToolContext,
            _arguments: Value,
        ) -> CoreResult<ToolResult> {
            Ok(ToolResult::success(self.0))
        }
    }

    #[test]
    fn a_higher_priority_tool_replaces_a_lower_one() {
        let mut registry = PluginRegistry::default();
        registry
            .register_tool("core", BUILTIN_PRIORITY, Arc::new(Named("read")))
            .unwrap();
        assert!(
            registry
                .register_tool("other", BUILTIN_PRIORITY, Arc::new(Named("read")))
                .is_err()
        );
        registry
            .register_tool("plugin", 0, Arc::new(Named("read")))
            .unwrap();
        assert_eq!(registry.tools()[0].1.name(), "read");
        assert!(
            registry
                .register_tool("low", -5, Arc::new(Named("read")))
                .is_err()
        );
    }

    struct NoopHook;
    #[async_trait]
    impl crate::Hook for NoopHook {}

    struct HookPlugin {
        id: &'static str,
        profile: bool,
        hooks_global: bool,
    }

    #[async_trait]
    impl Plugin for HookPlugin {
        fn manifest(&self) -> PluginManifest {
            PluginManifest {
                id: self.id.into(),
                version: "1".into(),
                display_name: self.id.into(),
                description: String::new(),
                priority: 0,
                hooks_global: self.hooks_global,
            }
        }
        fn profile(&self) -> Option<ChatProfile> {
            self.profile.then(|| ChatProfile {
                independent_model: false,
                inherit_tools: false,
                label: self.id.into(),
                system: String::new(),
                default: false,
                color: None,
                choices: Vec::new(),
            })
        }
        fn hooks(&self) -> Vec<Arc<dyn Hook>> {
            vec![Arc::new(NoopHook)]
        }
    }

    #[test]
    fn hooks_global_routes_profile_plugin_hooks_to_every_profile() {
        let mut registry = PluginRegistry::default();
        registry.register(Arc::new(HookPlugin { id: "scoped", profile: true, hooks_global: false })).unwrap();
        registry.register(Arc::new(HookPlugin { id: "global-profile", profile: true, hooks_global: true })).unwrap();
        registry.register(Arc::new(HookPlugin { id: "plain", profile: false, hooks_global: false })).unwrap();

        assert_eq!(registry.hooks_for(None).len(), 2);
        assert_eq!(registry.hooks_for(Some("manager")).len(), 2);
        assert_eq!(registry.hooks_for(Some("other")).len(), 2);
    }

    struct ToolPlugin {
        id: &'static str,
        tools: Vec<Arc<dyn Tool>>,
        unloaded: Arc<std::sync::atomic::AtomicUsize>,
    }

    #[async_trait]
    impl Plugin for ToolPlugin {
        fn manifest(&self) -> PluginManifest {
            PluginManifest {
                id: self.id.into(),
                version: "1".into(),
                display_name: self.id.into(),
                description: String::new(),
                priority: 0,
                hooks_global: false,
            }
        }
        fn tools(&self) -> Vec<Arc<dyn Tool>> {
            self.tools.clone()
        }
        fn on_unload(&self) {
            self.unloaded.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[test]
    fn failed_replace_restores_old_entry_without_unloading_it() {
        let mut registry = PluginRegistry::default();
        let unloaded_a = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let unloaded_b = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        registry
            .register(Arc::new(ToolPlugin {
                id: "alpha",
                tools: vec![Arc::new(Named("foo"))],
                unloaded: unloaded_a.clone(),
            }))
            .unwrap();
        registry
            .register(Arc::new(ToolPlugin {
                id: "beta",
                tools: vec![Arc::new(Named("bar"))],
                unloaded: unloaded_b.clone(),
            }))
            .unwrap();

        // `bar` is owned by beta at the same priority, so replacing alpha with it must fail cleanly.
        let failed = registry.replace(Arc::new(ToolPlugin {
            id: "alpha",
            tools: vec![Arc::new(Named("baz")), Arc::new(Named("bar"))],
            unloaded: unloaded_a.clone(),
        }));
        assert!(failed.is_err());
        assert_eq!(unloaded_a.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(unloaded_b.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(registry.plugin("alpha").is_some());
        assert!(registry.plugin("beta").is_some());
        assert_eq!(registry.get_tool("foo").unwrap().name(), "foo");
        assert!(registry.get_tool("baz").is_none());
        assert_eq!(registry.get_tool("bar").unwrap().name(), "bar");

        registry
            .replace(Arc::new(ToolPlugin {
                id: "alpha",
                tools: vec![Arc::new(Named("baz"))],
                unloaded: unloaded_a.clone(),
            }))
            .unwrap();
        assert_eq!(unloaded_a.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(registry.get_tool("foo").is_none());
        assert_eq!(registry.get_tool("baz").unwrap().name(), "baz");
    }

    #[test]
    fn failed_replace_restores_overwritten_third_party_tools() {
        let mut registry = PluginRegistry::default();
        let unloaded_a = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        registry
            .register(Arc::new(ToolPlugin {
                id: "alpha",
                tools: vec![Arc::new(Named("foo"))],
                unloaded: unloaded_a.clone(),
            }))
            .unwrap();
        registry
            .register(Arc::new(ToolPlugin {
                id: "beta",
                tools: vec![Arc::new(Named("bar"))],
                unloaded: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            }))
            .unwrap();
        // Low-priority third-party tool that alpha's replacement would overwrite first.
        let third_tool: Arc<dyn Tool> = Arc::new(Named("shared"));
        registry
            .register_tool("third", -50, third_tool.clone())
            .unwrap();

        // `shared` gets overwritten by alpha (priority 0 > -50), then `bar` fails against beta.
        let failed = registry.replace(Arc::new(ToolPlugin {
            id: "alpha",
            tools: vec![Arc::new(Named("shared")), Arc::new(Named("bar"))],
            unloaded: unloaded_a.clone(),
        }));
        assert!(failed.is_err());
        let shared_entry = registry.tools.get("shared").unwrap();
        assert_eq!(shared_entry.plugin_id, "third");
        assert!(Arc::ptr_eq(&shared_entry.tool, &third_tool));
        assert_eq!(shared_entry.priority, -50);
        assert_eq!(registry.tools.get("foo").unwrap().plugin_id, "alpha");
        assert_eq!(registry.tools.get("bar").unwrap().plugin_id, "beta");
        assert_eq!(
            registry.tools.values().filter(|t| t.plugin_id == "alpha").count(),
            1
        );
        assert_eq!(unloaded_a.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert!(registry.plugin("alpha").is_some());
    }

    struct SkillPlugin {
        id: &'static str,
        skills: Vec<SkillSpec>,
        tools: Vec<Arc<dyn Tool>>,
    }

    #[async_trait]
    impl Plugin for SkillPlugin {
        fn manifest(&self) -> PluginManifest {
            PluginManifest {
                id: self.id.into(),
                version: "1".into(),
                display_name: self.id.into(),
                description: String::new(),
                priority: 0,
                hooks_global: false,
            }
        }
        fn tools(&self) -> Vec<Arc<dyn Tool>> {
            self.tools.clone()
        }
        fn skills(&self) -> Vec<SkillSpec> {
            self.skills.clone()
        }
    }

    fn skill(id: &str, prompt: &str, tool: &str) -> SkillSpec {
        SkillSpec {
            id: id.into(),
            name: None,
            description: String::new(),
            prompt: prompt.into(),
            tools: vec![tool.into()],
            priority: 0,
            default_enabled: false,
        }
    }

    #[test]
    fn registry_skills_track_enabled_replace_and_unregister() {
        let mut registry = PluginRegistry::default();
        registry
            .register(Arc::new(SkillPlugin {
                id: "alpha",
                skills: vec![skill("local", "body", "foo")],
                tools: vec![Arc::new(Named("foo"))],
            }))
            .unwrap();
        let listed = registry.skills();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].1.id, "alpha:local");
        assert_eq!(listed[0].1.name.as_deref(), Some("local"));

        registry.set_enabled("alpha", false).unwrap();
        assert!(registry.skills().is_empty());
        registry.set_enabled("alpha", true).unwrap();
        assert_eq!(registry.skills().len(), 1);

        registry
            .replace(Arc::new(SkillPlugin {
                id: "alpha",
                skills: vec![skill("beta-skill", "new body", "bar")],
                tools: vec![Arc::new(Named("bar"))],
            }))
            .unwrap();
        let listed = registry.skills();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].1.id, "alpha:beta-skill");
        assert!(registry.get_tool("foo").is_none());
        assert!(registry.get_tool("bar").is_some());

        registry.unregister("alpha");
        assert!(registry.skills().is_empty());
        assert!(registry.get_tool("bar").is_none());
    }
}
