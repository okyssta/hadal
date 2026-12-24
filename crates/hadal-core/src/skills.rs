use std::path::{Path, PathBuf};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::Result;
use crate::model::ToolSpec;
use crate::tools::{Tool, ToolCtx, ToolOutput};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    pub body: String,
}

/// Scans `<home>/skills/*/SKILL.md`. The frontmatter contract is intentionally
/// the same as Hermes/Claude skills: `name` and `description` between `---` fences.
pub struct SkillRegistry {
    skills: Vec<Skill>,
}

impl SkillRegistry {
    pub fn load(dir: &Path) -> Self {
        let mut skills = Vec::new();
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Self { skills };
        };
        for e in entries.filter_map(|e| e.ok()) {
            let path = e.path().join("SKILL.md");
            if !path.exists() {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(&path) {
                if let Some(s) = parse_skill(&path, &text) {
                    skills.push(s);
                }
            }
        }
        skills.sort_by(|a, b| a.name.cmp(&b.name));
        Self { skills }
    }

    pub fn len(&self) -> usize {
        self.skills.len()
    }
    pub fn is_empty(&self) -> bool {
        self.skills.is_empty()
    }

    pub fn index(&self) -> String {
        if self.skills.is_empty() {
            return String::new();
        }
        let mut out = String::from(
            "\n\n<skills>\nLoad a skill with the skill_view tool before doing a task it covers:\n",
        );
        for s in self.skills.iter().take(80) {
            out.push_str(&format!("- {}: {}\n", s.name, s.description));
        }
        out.push_str("</skills>");
        out
    }

    pub fn view(&self, name: &str) -> Option<&Skill> {
        self.skills
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(name))
    }

    pub fn list(&self) -> Vec<&Skill> {
        self.skills.iter().collect()
    }
}

fn parse_skill(path: &Path, text: &str) -> Option<Skill> {
    let mut name = path
        .parent()
        .and_then(|p| p.file_name())
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let mut description = String::new();
    let mut body = text;
    if let Some(rest) = text.strip_prefix("---") {
        if let Some(end) = rest.find("\n---") {
            let fm = &rest[..end];
            body = &rest[end + 4..];
            for line in fm.lines() {
                if let Some((k, v)) = line.split_once(':') {
                    let v = v.trim().trim_matches('"').trim_matches('\'');
                    match k.trim() {
                        "name" if !v.is_empty() => name = v.to_string(),
                        "description" if !v.is_empty() => description = v.to_string(),
                        _ => {}
                    }
                }
            }
        }
    }
    if name.is_empty() {
        return None;
    }
    Some(Skill {
        name,
        description,
        path: path.to_path_buf(),
        body: body.trim_start_matches('\n').to_string(),
    })
}

pub struct SkillListTool;

#[async_trait]
impl Tool for SkillListTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "skill_list".into(),
            description: "List installed skills with their descriptions.".into(),
            parameters: json!({"type": "object", "properties": {}}),
        }
    }
    async fn execute(&self, ctx: &ToolCtx, _args: Value) -> Result<ToolOutput> {
        let Some(reg) = &ctx.skills else {
            return Ok(ToolOutput::ok("no skills installed"));
        };
        if reg.is_empty() {
            return Ok(ToolOutput::ok("no skills installed"));
        }
        let lines: Vec<String> = reg
            .list()
            .iter()
            .map(|s| format!("{}: {}", s.name, s.description))
            .collect();
        Ok(ToolOutput::ok(lines.join("\n")))
    }
}

pub struct SkillViewTool;

#[async_trait]
impl Tool for SkillViewTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "skill_view".into(),
            description: "Read a skill's full instructions by name.".into(),
            parameters: json!({
                "type": "object",
                "properties": {"name": {"type": "string"}},
                "required": ["name"]
            }),
        }
    }
    async fn execute(&self, ctx: &ToolCtx, args: Value) -> Result<ToolOutput> {
        let Some(reg) = &ctx.skills else {
            return Ok(ToolOutput::err("no skills installed"));
        };
        let name = args["name"].as_str().unwrap_or_default();
        match reg.view(name) {
            Some(s) => Ok(ToolOutput::ok(&s.body)),
            None => Ok(ToolOutput::err(format!("skill '{name}' not found"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frontmatter() {
        let tmp = std::env::temp_dir().join(format!("hadal-skill-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join("demo")).unwrap();
        let p = tmp.join("demo/SKILL.md");
        std::fs::write(
            &p,
            "---\nname: demo\ndescription: A demo skill\n---\n\n# Demo\nDo the thing.\n",
        )
        .unwrap();
        let reg = SkillRegistry::load(&tmp);
        assert_eq!(reg.len(), 1);
        let s = reg.view("demo").unwrap();
        assert_eq!(s.description, "A demo skill");
        assert!(s.body.contains("Do the thing"));
        std::fs::remove_dir_all(tmp).ok();
    }
}
