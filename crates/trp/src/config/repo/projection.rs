use super::*;
use crate::config::{Entry, check};
use std::fs;
use troupe_contract::{
    project_board::{BoardPlacement, BoardTemplate, TemplateWidget},
    repo_config::{
        RepoProjectConfig, RepoRole, RepoRoleResolutionStatus, RepoRoleStatus, RepoSkillRef,
    },
};

impl Catalog {
    fn synthetic_role_id(project: &str, slug: &str) -> String {
        format!("role:repo:{}:{}", project.replace(':', "_"), slug)
    }

    pub(crate) fn is_synthetic_repo_role(&self, id: &str) -> bool {
        self.synthetic_repo_roles.contains_key(id)
    }

    fn remove_repo_roles(&mut self, project: &str) {
        let ids = self
            .synthetic_repo_roles
            .iter()
            .filter(|(_, owner)| owner.as_str() == project)
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for id in ids {
            self.synthetic_repo_roles.remove(&id);
            self.entries.remove(&id);
        }
    }

    pub(crate) fn ensure_repo_roles(
        &mut self,
        project: &str,
        parsed: &RepoProjectConfig,
        binding: &Binding,
    ) {
        self.remove_repo_roles(project);
        for role in &parsed.roles {
            if self.resolved_role_id(role, binding).is_some() {
                continue;
            }
            let id = Self::synthetic_role_id(project, &role.role);
            let entry = Entry {
                kind: Kind::Role,
                path: self
                    .root
                    .join("roles")
                    .join(format!("{}.md", id.replace(':', "_"))),
                doc: crate::config::Document {
                    id: id.clone(),
                    project_id: None,
                    repo_config: None,
                    config: json!({
                        "name": role.name.clone().unwrap_or_else(|| role.role.clone()),
                        "instructions": "",
                        "writesCode": role.writes_code,
                    }),
                },
                checks: Vec::new(),
                hosting: None,
                closed: false,
                pack: None,
                source_link: None,
                directory_kind: None,
                command_approvals: Vec::new(),
                repo_roles: Vec::new(),
            };
            self.synthetic_repo_roles
                .insert(id.clone(), project.to_owned());
            self.entries.insert(id.clone(), entry);
        }
    }

    fn member_id(&self, project: &str, role: &RepoRole, binding: &Binding) -> String {
        if let Some(binding) = binding
            .role_bindings
            .get(&role.role)
            .filter(|binding| !binding.project_only)
            .and_then(|binding| binding.role_id.as_deref())
            && self.entries.get(binding).is_some_and(|entry| {
                entry.kind == Kind::Role && !self.is_synthetic_repo_role(binding)
            })
        {
            return binding.to_owned();
        }
        if let Some(id) = self.resolved_role_id(role, binding) {
            return id;
        }
        Self::synthetic_role_id(project, &role.role)
    }

    fn pack_for(&self, skill: &RepoSkillRef) -> Option<&str> {
        self.entries
            .values()
            .find(|pack| {
                let cfg = &pack.doc.config;
                pack.kind == Kind::SkillPack
                    && cfg["source"]["kind"] == "git"
                    && cfg["source"]["url"] == skill.source_url
                    && skill
                        .locked_commit
                        .as_deref()
                        .is_none_or(|sha| cfg["lockedCommit"] == sha)
            })
            .map(|e| e.doc.id.as_str())
    }

    fn skill_source(&self, selection: &Value) -> Option<&Value> {
        let pack = self.entries.get(selection["packId"].as_str()?)?;
        (pack.kind == Kind::SkillPack).then_some(&pack.doc.config)
    }

    fn member(
        &self,
        project: &str,
        binding: &Binding,
        role: &RepoRole,
        previous: &Entry,
    ) -> Result<Value, Fault> {
        let id = self.member_id(project, role, binding);
        check(
            self.entries.contains_key(&id),
            format!("Missing Role {}", role.role),
        )?;
        let kept = previous.members().iter().find(|m| m["roleId"] == id);
        let order = kept
            .map(|m| m["cliOrder"].clone())
            .or_else(|| previous.members().first().map(|m| m["cliOrder"].clone()))
            .or_else(|| {
                self.entries
                    .values()
                    .find(|e| e.kind == Kind::CliProfile)
                    .map(|e| json!([e.doc.id]))
            })
            .ok_or_else(|| {
                Fault::invalid(format!("Select a local CLI Profile for {}", role.role))
            })?;
        let mut skills = role
            .skills
            .iter()
            .filter_map(|s| {
                self.pack_for(s)
                    .map(|pack| json!({"packId":pack,"skill":s.skill}))
            })
            .collect::<Vec<_>>();
        if let Some(items) = kept.and_then(|m| m["skills"].as_array()) {
            skills.extend(
                items
                    .iter()
                    .filter(|s| {
                        self.skill_source(s)
                            .is_some_and(|cfg| cfg["source"]["kind"] == "directory")
                    })
                    .cloned(),
            );
        }
        Ok(
            json!({"roleId":id,"count":role.count,"overrides":binding.text(&role_file(&role.role)),"cliOrder":order,"skills":skills}),
        )
    }

    fn resolved_role_id(&self, role: &RepoRole, binding: &Binding) -> Option<String> {
        if binding
            .role_bindings
            .get(&role.role)
            .is_some_and(|binding| binding.project_only)
        {
            return None;
        }
        if let Some(id) = binding
            .role_bindings
            .get(&role.role)
            .and_then(|b| b.role_id.as_deref())
            .filter(|id| {
                self.entries
                    .get(*id)
                    .is_some_and(|e| e.kind == Kind::Role && !self.is_synthetic_repo_role(id))
            })
        {
            return Some(id.to_owned());
        }
        let stable = format!("role:{}", role.role);
        if self
            .entries
            .get(&stable)
            .is_some_and(|entry| entry.kind == Kind::Role)
            && !self.is_synthetic_repo_role(&stable)
        {
            return Some(stable);
        }
        let name = role.name.as_deref().unwrap_or(&role.role);
        self.entries
            .values()
            .find(|entry| {
                entry.kind == Kind::Role
                    && !self.is_synthetic_repo_role(&entry.doc.id)
                    && entry.doc.config["name"]
                        .as_str()
                        .is_some_and(|value| value.eq_ignore_ascii_case(name))
            })
            .map(|entry| entry.doc.id.clone())
    }

    pub(crate) fn repo_role_statuses(&self, id: &str) -> Result<Vec<RepoRoleStatus>, Fault> {
        let entry = self.get(Kind::Project, id)?;
        let Some(binding) = entry.doc.repo_config.as_ref() else {
            return Ok(Vec::new());
        };
        let parsed = manifest(&binding.files).map_err(invalid)?;
        let mut seen = BTreeMap::<String, String>::new();
        let mut statuses = Vec::with_capacity(parsed.roles.len());
        for role in parsed.roles {
            let role_id = self.resolved_role_id(&role, binding);
            if let Some(id) = &role_id
                && let Some(previous) = seen.insert(id.clone(), role.role.clone())
                && previous != role.role
            {
                return Err(Fault::invalid(format!(
                    "Repository Role slugs '{}' and '{}' both map to global Role {}",
                    previous, role.role, id
                )));
            }
            let configured = binding.role_bindings.get(&role.role);
            let status = if configured.is_some_and(|b| b.project_only) {
                RepoRoleResolutionStatus::ProjectOnly
            } else if configured.and_then(|b| b.role_id.as_ref()).is_some() {
                RepoRoleResolutionStatus::Bound
            } else if role_id.is_some() {
                RepoRoleResolutionStatus::Matched
            } else {
                RepoRoleResolutionStatus::Unresolved
            };
            statuses.push(RepoRoleStatus {
                role: role.role,
                name: role.name,
                writes_code: role.writes_code,
                status,
                role_id: role_id.map(troupe_contract::ids::RoleId),
            });
        }
        Ok(statuses)
    }

    pub(crate) fn unresolved_repo_role(
        &self,
        project: &str,
        role_id: &str,
    ) -> Result<Option<String>, Fault> {
        let entry = self.get(Kind::Project, project)?;
        let Some(binding) = entry.doc.repo_config.as_ref() else {
            return Ok(None);
        };
        let parsed = manifest(&binding.files).map_err(invalid)?;
        let statuses = self.repo_role_statuses(project)?;
        for (role, status) in parsed.roles.iter().zip(statuses) {
            if self.member_id(project, role, binding) == role_id
                && matches!(status.status, RepoRoleResolutionStatus::Unresolved)
            {
                return Ok(Some(role.role.clone()));
            }
        }
        Ok(None)
    }

    pub(crate) fn stable_repo_role_id(&self, slug: &str) -> Option<String> {
        let id = format!("role:{slug}");
        self.entries
            .get(&id)
            .filter(|entry| entry.kind == Kind::Role && !self.is_synthetic_repo_role(&id))
            .map(|_| id)
    }

    pub(crate) fn stage_repo_project(&mut self, config: Value) -> Result<String, Fault> {
        let project = self.new_entry(Kind::Project, None, config)?;
        let id = project.doc.id.clone();
        self.entries.insert(id.clone(), project);
        Ok(id)
    }

    pub(crate) fn init_repo_files(&self, id: &str) -> Result<Files, Fault> {
        let project = self.project(id)?;
        check(
            project.repo_config_mode == troupe_contract::repo_config::RepoConfigMode::Local,
            "Project already uses repository configuration",
        )?;
        let manager = self
            .project_managers(&troupe_contract::ids::ProjectId(id.to_owned()))?
            .into_iter()
            .next();
        let team_id = manager
            .as_ref()
            .map(|manager| manager.config.default_team_id.0.clone())
            .or_else(|| {
                self.entries
                    .values()
                    .find(|entry| {
                        entry.kind == Kind::Team && entry.doc.project_id.as_deref() == Some(id)
                    })
                    .map(|entry| entry.doc.id.clone())
            });
        let team = team_id.as_deref().map(|team| self.team(team)).transpose()?;
        let mut roles = Vec::new();
        if let Some(team) = &team {
            for member in &team.config.roles {
                let role = self.role(&member.role_id.0)?;
                let slug = member
                    .role_id
                    .0
                    .strip_prefix("role:")
                    .unwrap_or(&member.role_id.0)
                    .to_ascii_lowercase();
                check(
                    troupe_contract::repo_config::valid_slug(&slug),
                    format!("Role {} cannot be exported to .troupe", member.role_id.0),
                )?;
                let skills = member
                    .skills
                    .iter()
                    .filter_map(|selection| {
                        let pack = self.entries.get(&selection.pack_id.0)?;
                        (pack.kind == Kind::SkillPack && pack.doc.config["source"]["kind"] == "git")
                            .then(|| {
                                Some(RepoSkillRef {
                                    source_url: pack.doc.config["source"]["url"]
                                        .as_str()?
                                        .to_owned(),
                                    skill: selection.skill.clone(),
                                    locked_commit: pack.doc.config["lockedCommit"]
                                        .as_str()
                                        .map(str::to_owned),
                                })
                            })
                            .flatten()
                    })
                    .collect();
                roles.push(RepoRole {
                    role: slug.clone(),
                    name: Some(role.config.name.clone()),
                    writes_code: role.config.writes_code,
                    count: member.count,
                    skills,
                });
            }
        }
        let config = RepoProjectConfig {
            schema_version: 1,
            name: Some(project.config.name.clone()),
            integration_branch: (!project.config.integration_branch.is_empty())
                .then(|| project.config.integration_branch.clone()),
            tracker_url: project.config.tracker_url.clone(),
            prepare_command: project.config.prepare_command.clone(),
            cleanup_command: project.config.cleanup_command.clone(),
            roles,
        };
        let mut files = Files::new();
        files.insert(
            PROJECT.to_owned(),
            format!(
                "{}\n",
                serde_json::to_string_pretty(&config)
                    .map_err(|error| Fault::invalid(error.to_string()))?
            ),
        );
        if !project.config.rules.trim().is_empty() {
            files.insert("rules.md".into(), project.config.rules.clone());
        }
        if let Some(manager) = manager
            && (!manager.config.scope.trim().is_empty()
                || !manager.config.handbook.trim().is_empty())
        {
            let body = if manager.config.scope.trim().is_empty() {
                manager.config.handbook
            } else {
                format!(
                    "---\nscope: {}\n---\n{}",
                    serde_json::to_string(&manager.config.scope)
                        .map_err(|error| Fault::invalid(error.to_string()))?,
                    manager.config.handbook
                )
            };
            files.insert("manager.md".into(), body);
        }
        if let Some(team) = team {
            for member in team.config.roles {
                let slug = member
                    .role_id
                    .0
                    .strip_prefix("role:")
                    .unwrap_or(&member.role_id.0)
                    .to_ascii_lowercase();
                if !member.overrides.trim().is_empty() {
                    files.insert(role_file(&slug), member.overrides);
                }
            }
        }
        let board_path = self.project_board_path(id);
        if board_path.is_file() {
            let raw: Value = serde_json::from_slice(
                &fs::read(board_path).map_err(|error| Fault::invalid(error.to_string()))?,
            )
            .map_err(|error| Fault::invalid(error.to_string()))?;
            let widgets = raw
                .get("customWidgets")
                .map(|value| {
                    value
                        .as_array()
                        .map(Vec::as_slice)
                        .context("dashboard.json customWidgets must be an array")
                })
                .transpose()?
                .unwrap_or(&[])
                .iter()
                .cloned()
                .map(|value| {
                    serde_json::from_value::<TemplateWidget>(value).map_err(|error| {
                        Fault::invalid(format!("Invalid dashboard Widget: {error}"))
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            let layout = raw["layout"]
                .as_array()
                .cloned()
                .map(|value| serde_json::from_value::<Vec<BoardPlacement>>(Value::Array(value)))
                .transpose()
                .map_err(|error| Fault::invalid(error.to_string()))?;
            if !widgets.is_empty() || layout.as_ref().is_some_and(|layout| !layout.is_empty()) {
                files.insert(
                    "dashboard.json".into(),
                    format!(
                        "{}\n",
                        serde_json::to_string_pretty(&BoardTemplate {
                            schema_version: 1,
                            widgets,
                            layout,
                        })
                        .map_err(|error| Fault::invalid(error.to_string()))?
                    ),
                );
            }
        }
        Ok(files)
    }

    pub(crate) fn bind_repo(
        &mut self,
        id: &str,
        files: Files,
        branch: Option<String>,
    ) -> Result<Vec<String>, Fault> {
        validate(&files).map_err(invalid)?;
        let parsed = manifest(&files)?;
        let entry = self.get(Kind::Project, id)?;
        check(
            entry.source_link.is_none(),
            "Detach linked Project rules before using .troupe",
        )?;
        let saved = entry.doc.repo_config.clone();
        let owned = |kind| {
            self.entries
                .values()
                .find(|e| e.kind == kind && e.doc.project_id.as_deref() == Some(id))
                .map(|e| e.doc.id.clone())
        };
        let manager = saved
            .as_ref()
            .and_then(|b| b.manager.clone())
            .filter(|s| {
                self.entries.get(s).is_some_and(|entry| {
                    entry.kind == Kind::Manager && entry.doc.project_id.as_deref() == Some(id)
                })
            })
            .or_else(|| owned(Kind::Manager));
        let team = manager
            .as_ref()
            .and_then(|m| {
                self.entries[m].doc.config["defaultTeamId"]
                    .as_str()
                    .map(str::to_owned)
            })
            .or_else(|| {
                saved
                    .as_ref()
                    .and_then(|b| b.team.clone())
                    .filter(|s| self.entries.contains_key(s))
            })
            .or_else(|| owned(Kind::Team));
        let binding = Binding {
            files,
            branch,
            team,
            manager,
            role_bindings: saved
                .map(|binding| binding.role_bindings)
                .unwrap_or_default(),
        };
        self.ensure_repo_roles(id, &parsed, &binding);
        let mut changed = vec![id.to_owned()];
        binding.apply_project(&mut self.entries.get_mut(id).unwrap().doc.config, &parsed);
        self.entries.get_mut(id).unwrap().doc.repo_config = Some(binding.clone());
        let statuses = self.repo_role_statuses(id)?;
        self.entries.get_mut(id).unwrap().repo_roles = statuses;
        self.check_repo_rules(id, &parsed, &binding)?;
        if let Some(manager_id) = &binding.manager {
            let (scope, handbook) = super::manager(binding.text("manager.md"))?;
            let cfg = &mut self.entries.get_mut(manager_id).unwrap().doc.config;
            cfg["scope"] = json!(scope);
            cfg["handbook"] = json!(handbook);
            changed.push(manager_id.clone());
        }
        if let Some(team_id) = &binding.team {
            let previous = self.get(Kind::Team, team_id)?;
            self.check_owner(previous, id)?;
            let members = parsed
                .roles
                .iter()
                .map(|role| self.member(id, &binding, role, previous))
                .collect::<Result<Vec<_>, _>>()?;
            self.entries.get_mut(team_id).unwrap().doc.config["roles"] = json!(members);
            changed.push(team_id.clone());
        }
        Ok(changed)
    }

    pub(crate) fn detach_repo(&mut self, id: &str) -> Result<(), Fault> {
        let mut project = self.project(id)?;
        check(
            project.repo_config_mode == troupe_contract::repo_config::RepoConfigMode::Repo,
            "Only a repository Project can detach .troupe/",
        )?;
        let roles = self
            .entries
            .values()
            .filter(|entry| entry.kind == Kind::Team && entry.doc.project_id.as_deref() == Some(id))
            .flat_map(Entry::members)
            .filter_map(|member| member["roleId"].as_str())
            .filter(|role| self.is_synthetic_repo_role(role))
            .filter_map(|role| role.rsplit(':').next())
            .collect::<BTreeSet<_>>();
        if !roles.is_empty() {
            return Err(Fault::invalid(format!(
                "Create or bind a global Role for {} or remove these Roles from the Team before detaching .troupe/.",
                roles.into_iter().collect::<Vec<_>>().join(", ")
            )));
        }
        self.remove_repo_roles(id);
        let entry = self.entries.get_mut(id).unwrap();
        entry.doc.repo_config = None;
        entry.repo_roles.clear();
        let config = &mut project.config;
        if let Some(troupe_contract::config::MachineCommands::Override {
            prepare_command,
            cleanup_command,
        }) = config.machine_commands.remove(&config.primary_machine_id.0)
        {
            config.prepare_command = prepare_command;
            config.cleanup_command = cleanup_command;
            entry.doc.config = json!(config);
        }
        Ok(())
    }

    pub(crate) fn prepare_repo_binding(
        &self,
        id: &str,
        files: Files,
        branch: Option<String>,
    ) -> Result<(Catalog, Vec<String>), Fault> {
        let mut candidate = self.clone();
        if let Some(entry) = candidate.entries.get_mut(id) {
            entry.source_link = None;
        }
        let changed = candidate.bind_repo(id, files, branch)?;
        Ok((candidate, changed))
    }

    pub(crate) fn changed_repo_entries(&self, old: &Self, changed: &mut Vec<String>) {
        changed.retain(|id| {
            old.entries
                .get(id)
                .is_none_or(|entry| entry.doc != self.entries[id].doc)
        });
    }

    fn check_repo_rules(
        &self,
        project: &str,
        parsed: &RepoProjectConfig,
        binding: &Binding,
    ) -> Result<(), Fault> {
        for role in &parsed.roles {
            let id = self.member_id(project, role, binding);
            let instructions = self
                .entries
                .get(&id)
                .and_then(|e| e.doc.config["instructions"].as_str())
                .unwrap_or("");
            rules::compose(&[
                instructions,
                binding.text("rules.md"),
                binding.text(&role_file(&role.role)),
            ])?;
        }
        Ok(())
    }

    pub(crate) fn repo_revision(&self, project: &str) -> String {
        let docs = self
            .entries
            .values()
            .map(|e| &e.doc)
            .filter(|doc| doc.id == project || doc.project_id.as_deref() == Some(project))
            .collect::<Vec<_>>();
        troupe_contract::openrpc::canonical_sha256(&json!(docs))
    }

    pub(crate) fn apply_repo_entries(
        &mut self,
        candidate: &Self,
        changed: &[String],
    ) -> Result<(), Fault> {
        for id in changed {
            let entry = candidate
                .entries
                .get(id)
                .ok_or_else(|| Fault::missing(id))?;
            self.entries.insert(id.clone(), entry.clone());
        }
        Ok(())
    }

    pub(crate) fn repo_files(&self, id: &str) -> Option<&Files> {
        self.entries
            .get(id)?
            .doc
            .repo_config
            .as_ref()
            .map(|binding| &binding.files)
    }

    pub(crate) fn repo_project_id(&self, id: &str) -> Option<String> {
        let entry = self.entries.get(id)?;
        let owner = entry.doc.project_id.as_deref().unwrap_or(id);
        self.repo_files(owner).map(|_| owner.to_owned())
    }

    pub(crate) fn repo_value(&self, id: &str) -> Result<Value, Fault> {
        Ok(self
            .entries
            .get(id)
            .ok_or_else(|| Fault::missing(id))?
            .value()?)
    }

    pub(crate) fn rebind(&mut self, id: &str) -> Result<Vec<String>, Fault> {
        let binding = self
            .get(Kind::Project, id)?
            .doc
            .repo_config
            .clone()
            .context("Missing .troupe binding")?;
        self.bind_repo(id, binding.files, binding.branch)
    }

    pub(crate) fn resolve_repo_role(
        &mut self,
        project: &str,
        slug: &str,
        role_id: Option<String>,
        project_only: bool,
    ) -> Result<Vec<String>, Fault> {
        let current = self
            .get(Kind::Project, project)?
            .doc
            .repo_config
            .clone()
            .context("Missing .troupe binding")?;
        let parsed = manifest(&current.files).map_err(invalid)?;
        check(
            parsed.roles.iter().any(|role| role.role == slug),
            format!("Unknown repository Role {slug}"),
        )?;
        if !project_only {
            let id = role_id
                .as_deref()
                .ok_or_else(|| Fault::invalid("Bind an existing Role ID".into()))?;
            check(
                self.entries.get(id).is_some_and(|entry| {
                    entry.kind == Kind::Role && !self.is_synthetic_repo_role(id)
                }),
                "Role does not exist",
            )?;
        }
        let mut binding = current;
        binding.role_bindings.insert(
            slug.to_owned(),
            super::RoleBinding {
                role_id: role_id.clone(),
                project_only,
            },
        );
        self.entries.get_mut(project).unwrap().doc.repo_config = Some(binding.clone());
        let changed = self.bind_repo(project, binding.files, binding.branch)?;
        Ok(changed)
    }

    pub(in crate::config) fn writes_code(
        &self,
        project: &Entry,
        team: &str,
        role: &str,
    ) -> Result<bool, Fault> {
        let Some(binding) = project
            .doc
            .repo_config
            .as_ref()
            .filter(|b| b.team.as_deref() == Some(team))
        else {
            return Ok(true);
        };
        Ok(manifest(&binding.files)?
            .roles
            .iter()
            .any(|r| self.member_id(&project.doc.id, r, binding) == role && r.writes_code))
    }

    fn shared_skills(&self, member: &Value, previous: &[RepoSkillRef]) -> Vec<RepoSkillRef> {
        let mut result = Vec::new();
        for selection in member["skills"].as_array().into_iter().flatten() {
            let Some(cfg) = self.skill_source(selection) else {
                continue;
            };
            let Some(url) = cfg["source"]["url"]
                .as_str()
                .filter(|_| cfg["source"]["kind"] == "git")
            else {
                continue;
            };
            let Some(skill) = selection["skill"].as_str() else {
                continue;
            };
            let kept = previous.iter().find(|s| {
                s.source_url == url
                    && s.skill == skill
                    && self.pack_for(s) == selection["packId"].as_str()
            });
            result.push(kept.cloned().unwrap_or_else(|| RepoSkillRef {
                source_url: url.to_owned(),
                skill: skill.to_owned(),
                locked_commit: cfg["lockedCommit"].as_str().map(str::to_owned),
            }));
        }
        if result
            .iter()
            .eq(previous.iter().filter(|s| self.pack_for(s).is_some()))
        {
            return previous.to_vec();
        }
        result.extend(
            previous
                .iter()
                .filter(|s| self.pack_for(s).is_none())
                .cloned(),
        );
        result
    }

    fn project_roles(
        &self,
        project: &str,
        team: &Entry,
        config: &mut RepoProjectConfig,
        binding: &mut Binding,
    ) -> Result<(), Fault> {
        let mut previous = std::mem::take(&mut config.roles);
        let mut paths = BTreeSet::new();
        for member in team.members() {
            let id = member["roleId"].as_str().context("Missing roleId")?;
            let global = &self.get(Kind::Role, id)?.doc.config;
            let mut role = if let Some(i) = previous
                .iter()
                .position(|r| self.member_id(project, r, binding) == id)
            {
                previous.remove(i)
            } else {
                let slug = id.strip_prefix("role:").unwrap_or("");
                check(
                    troupe_contract::repo_config::valid_slug(slug),
                    "Invalid role slug for .troupe",
                )?;
                RepoRole {
                    role: slug.to_owned(),
                    name: global["name"].as_str().map(str::to_owned),
                    writes_code: global["writesCode"].as_bool().unwrap_or(true),
                    count: 0,
                    skills: Vec::new(),
                }
            };
            role.count =
                serde_json::from_value(member["count"].clone()).context("Invalid count")?;
            role.skills = self.shared_skills(member, &role.skills);
            let key = role_file(&role.role);
            let body = member["overrides"].as_str().unwrap_or("");
            if binding.text(&key) != body {
                binding.set_text(&key, body);
            }
            paths.insert(key);
            config.roles.push(role);
        }
        binding
            .files
            .retain(|k, _| !k.starts_with("roles/") || paths.contains(k));
        Ok(())
    }

    pub(crate) fn project_repo_changes(
        &mut self,
        old: &Self,
        id: &str,
        changed: &mut Vec<String>,
        dashboard: Option<BoardTemplate>,
        confirm_paths: bool,
    ) -> Result<(), Fault> {
        let Some(mut binding) = old.get(Kind::Project, id)?.doc.repo_config.clone() else {
            return Ok(());
        };
        let original = manifest(&binding.files)?;
        let mut config = original.clone();
        let project = self.project(id)?;
        for key in changed.iter() {
            let entry = self.entries.get(key).ok_or_else(|| Fault::missing(key))?;
            let before = &old.entries[key].doc.config;
            let after = &entry.doc.config;
            if key == id && shared_project_changed(before, after) {
                config.tracker_url = project.config.tracker_url.clone();
                config.prepare_command = project.config.prepare_command.clone();
                config.cleanup_command = project.config.cleanup_command.clone();
                if after["rules"] != before["rules"] {
                    binding.set_text("rules.md", &project.config.rules);
                }
            } else if binding.manager.as_ref() == Some(key) {
                if after["scope"] != before["scope"] || after["handbook"] != before["handbook"] {
                    let scope = after["scope"].as_str().unwrap_or("");
                    let body = after["handbook"].as_str().unwrap_or("");
                    let text = if scope.trim().is_empty() && manager(body)?.0.is_empty() {
                        body.to_owned()
                    } else {
                        format!("---\nscope: {}\n---\n{body}", json!(scope))
                    };
                    binding.set_text("manager.md", &text);
                }
                if after["defaultTeamId"] != before["defaultTeamId"] {
                    let new_id = after["defaultTeamId"].as_str().context("Missing Team")?;
                    self.project_roles(
                        id,
                        self.get(Kind::Team, new_id)?,
                        &mut config,
                        &mut binding,
                    )?;
                    binding.team = Some(new_id.to_owned());
                }
            } else if binding.team.as_ref() == Some(key)
                && self.shared_members(entry) != old.shared_members(&old.entries[key])
            {
                self.project_roles(id, entry, &mut config, &mut binding)?;
            }
        }
        if config != original {
            binding.set_json(PROJECT, &config)?;
        }
        if let Some(template) = dashboard {
            binding.set_json("dashboard.json", &template)?;
        }
        let prior = old.repo_files(id).unwrap();
        if prior != &binding.files {
            self.check_repo_rules(id, &config, &binding)?;
            let warnings = validate(&binding.files).map_err(invalid)?;
            if !confirm_paths && !warnings.is_empty() {
                let previous = validate(prior).map_err(invalid)?;
                if warnings.iter().any(|w| !previous.contains(w)) {
                    let mut fault = Fault::invalid(
                        "Confirm local absolute paths before writing .troupe".into(),
                    );
                    fault.data = Some(json!({"warnings":warnings}));
                    return Err(fault);
                }
            }
        }
        if self.entries[id].doc.repo_config.as_ref() != Some(&binding) {
            let project = &mut self.entries.get_mut(id).unwrap().doc;
            binding.apply_project(&mut project.config, &config);
            project.repo_config = Some(binding);
            if !changed.iter().any(|key| key == id) {
                changed.push(id.to_owned());
            }
        }
        Ok(())
    }

    fn shared_members(&self, team: &Entry) -> Vec<Value> {
        team.members()
            .iter()
            .map(|member| {
                let git: Vec<_> = member["skills"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|s| {
                        self.skill_source(s)
                            .is_some_and(|cfg| cfg["source"]["kind"] == "git")
                    })
                    .collect();
                json!([member["roleId"], member["count"], member["overrides"], git])
            })
            .collect()
    }
}

fn invalid(error: anyhow::Error) -> Fault {
    Fault::invalid(format!("Invalid .troupe configuration: {error:#}"))
}
