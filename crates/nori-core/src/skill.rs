use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillSpec {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default, alias = "text")]
    pub prompt: String,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub default_enabled: bool,
}

impl SkillSpec {
    pub fn for_plugin(&self, plugin_id: &str) -> Self {
        let id = if self.id.contains(':') {
            self.id.clone()
        } else {
            format!("{plugin_id}:{}", self.id)
        };
        let name = self
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| last_segment(&id).to_owned());
        Self {
            id,
            name: Some(name),
            description: self.description.clone(),
            prompt: self.prompt.clone(),
            tools: self.tools.clone(),
            priority: self.priority,
            default_enabled: self.default_enabled,
        }
    }

    pub fn resolved_name(&self) -> String {
        self.name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| last_segment(&self.id).to_owned())
    }
}

fn last_segment(id: &str) -> &str {
    id.rsplit(':').next().unwrap_or(id)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SkillOrigin {
    Plugin,
    Local,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub plugin_id: Option<String>,
    pub origin: SkillOrigin,
    pub tools: Vec<String>,
    pub priority: i32,
    pub default_enabled: bool,
    pub prompt: String,
}

impl SkillInfo {
    pub fn prompt_chars(&self) -> usize {
        self.prompt.chars().count()
    }

    fn from_spec(spec: SkillSpec, plugin_id: Option<String>) -> Self {
        let origin = if plugin_id.is_some() {
            SkillOrigin::Plugin
        } else {
            SkillOrigin::Local
        };
        Self {
            name: spec.resolved_name(),
            id: spec.id,
            description: spec.description,
            plugin_id,
            origin,
            tools: spec.tools,
            priority: spec.priority,
            default_enabled: spec.default_enabled,
            prompt: spec.prompt,
        }
    }
}

/// Merge plugin and local skills into one table sorted by id. Plugins win an id collision.
pub(crate) fn merge_skill_table(
    plugin_skills: Vec<(String, SkillSpec)>,
    local_skills: Vec<SkillSpec>,
) -> Vec<SkillInfo> {
    let mut by_id: BTreeMap<String, SkillInfo> = BTreeMap::new();
    for (plugin_id, spec) in plugin_skills {
        let normalized = spec.for_plugin(&plugin_id);
        by_id.insert(
            normalized.id.clone(),
            SkillInfo::from_spec(normalized, Some(plugin_id)),
        );
    }
    for spec in local_skills {
        if !by_id.contains_key(&spec.id) {
            by_id.insert(spec.id.clone(), SkillInfo::from_spec(spec, None));
        }
    }
    by_id.into_values().collect()
}

pub(crate) fn mounted_skills<'a>(all: &'a [SkillInfo], selected: &[String]) -> Vec<&'a SkillInfo> {
    let selected: BTreeSet<&str> = selected.iter().map(String::as_str).collect();
    let mut mounted: Vec<&SkillInfo> = all
        .iter()
        .filter(|skill| skill.default_enabled || selected.contains(skill.id.as_str()))
        .collect();
    mounted.sort_by(|a, b| (a.priority, &a.id).cmp(&(b.priority, &b.id)));
    mounted.dedup_by(|a, b| a.id == b.id);
    mounted
}

/// A tool referenced by an on-demand (non-default) skill requires that skill (or another skill
/// referencing it) to be mounted. Tools only referenced by default-enabled skills, or by no skill,
/// are ordinary tools.
pub(crate) fn skill_tool_allowed(
    all: &[SkillInfo],
    tool_name: &str,
    selected: &[String],
) -> bool {
    let mut bound = false;
    let selected: BTreeSet<&str> = selected.iter().map(String::as_str).collect();
    for skill in all.iter().filter(|skill| !skill.default_enabled) {
        if skill.tools.iter().any(|name| name == tool_name) {
            bound = true;
            if selected.contains(skill.id.as_str()) {
                return true;
            }
        }
    }
    !bound
}

#[derive(Deserialize)]
struct LocalSkillMeta {
    name: Option<String>,
    #[serde(default)]
    description: String,
    #[serde(default, alias = "text")]
    prompt: String,
    #[serde(default)]
    tools: Vec<String>,
    #[serde(default)]
    priority: i32,
    #[serde(default)]
    default_enabled: bool,
}

pub(crate) fn load_local_skills(dir: Option<&Path>) -> Vec<SkillSpec> {
    let Some(dir) = dir else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<_> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
        .collect();
    dirs.sort_by_key(|entry| entry.file_name());
    let mut skills = Vec::new();
    for entry in dirs {
        let id = entry.file_name().to_string_lossy().into_owned();
        if id.trim().is_empty() {
            continue;
        }
        let path = entry.path();
        let meta = std::fs::read(path.join("skill.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<LocalSkillMeta>(&bytes).ok());
        let skill_md = std::fs::read_to_string(path.join("SKILL.md")).ok();
        if skill_md.is_none() && meta.is_none() {
            continue;
        }
        let meta_prompt = meta.as_ref().map(|m| m.prompt.as_str()).unwrap_or("");
        let prompt = skill_md.unwrap_or_else(|| meta_prompt.to_owned());
        let tools = meta.as_ref().map(|m| m.tools.clone()).unwrap_or_default();
        if prompt.trim().is_empty() && tools.is_empty() {
            continue;
        }
        skills.push(SkillSpec {
            id,
            name: meta.as_ref().and_then(|m| m.name.clone()),
            description: meta.as_ref().map(|m| m.description.clone()).unwrap_or_default(),
            prompt,
            tools,
            priority: meta.as_ref().map(|m| m.priority).unwrap_or(0),
            default_enabled: meta.as_ref().map(|m| m.default_enabled).unwrap_or(false),
        });
    }
    skills
}
