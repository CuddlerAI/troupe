# Troupe

Troupe is a multi-Machine software factory built around Bot Teams. A single developer directs Managers responsible for different parts of a Project. Each Manager coordinates a team of CLI agents across Machines to deliver software.

## Language

### Organization and work

**Project**

A unit configured on the control plane. It combines a Git repository, integration branch and issue tracker or a plain local directory with the rules for that work. The primary Machine holds the authoritative source and runs Project environment commands by default. A Git Project can use existing repositories registered on other Machines or a base repository cache that Troupe maintains per Project.

_Avoid_ Space, Workspace and Repo in the UI hierarchy.

**Project Home**

A dedicated page where the Project owner can inspect the primary Machine, repository and quality dashboard and adjust the integration branch and each Manager's default Team.

**Widget**

A reusable quality metric that specifies what to collect, how to display it and how to assess health. Projects can use built-in or custom Widgets. The library stores metric definitions. The dashboard layout stores each Widget's position, size and current view.

**Manager**

A bot responsible for part of a Project. Its persistent configuration includes its scope, default Team, CLI order and handbook. It runs on demand, talks to the user across Sessions, breaks down tasks, starts Worktrees and summarizes deliveries.

_Avoid_ Coordinator, Supervisor and Primary Agent.

**Session**

An independent conversation between a user and a Manager with its own CLI session. In V1 a Session stays in draft until bound to a Worktree. That binding is permanent and unique.

_Avoid_ Thread, Chat and Window.

**Worktree**

A logical unit that a Manager starts for a task. The Project's primary Machine supplies the baseline and receives the deliverables. Collaborating Roles have Panes on one or more Machines, each with its own working directory such as a `git worktree` or review directory. The Worktree tracks the task file, zero or more delivery branches and overall status (idle, working, waiting for user input or complete). Use `git worktree` for the working directory created by Git.

_Avoid_ Task Run, Space and Tab.

**Pane**

A layout node in a Worktree's binary split tree. It references a Terminal on one Machine. A Role Pane represents one Role instance identified by its agent name for its entire lifetime. A plain shell Pane that the user creates by splitting has no Role.

_Avoid_ Window, Panel and Card.

**Terminal**

A terminal process and screen buffer held by herdr-core on a Machine. It has an identity independent of the Pane referencing it.

_Avoid_ Session.

**Archive**

The final step after delivery or abandonment. Troupe releases terminals, directories and branches and retains a read-only conversation and results for the Worktree and its Session.

_Avoid_ Delete, Close and Package.

### Teams and Roles

**Team**

A reusable staffing template specifying the Roles, instance counts and one to five ordered CLI model levels per Role. Teams are shared globally. A Project may customize its own copy. Each Worktree freezes its Team at launch.

_Avoid_ Crew, Squad and Group.

**Role**

A reusable definition of a bot's responsibilities, limits and conduct in `roles/*.md`. Examples include RD, Reviewer, Expert, Auditor, QA and Proto.

_Avoid_ Persona and Prompt Template.

**Handoff**

The transfer of ongoing work when a Manager or Role switches CLI providers or Machines. Troupe builds a Handoff file from files, Git state and conversation history and sends it to the target Machine for the new CLI. Coding Roles also transfer their current branch and uncommitted changes. A responsive outgoing CLI fills in the Handoff note.

_Avoid_ Hot Swap and Migration.

### Execution and extensions

**Machine**

A physical or virtual computer running herdr-core where Troupe can launch CLI processes.

_Avoid_ Host, Server, Node and Runner.

**Control plane**

The Troupe program on an always-on Machine. It manages Machines, CLI Profiles, Roles, global Teams, Projects and Managers. It schedules CLI processes through herdr-core and stores authoritative copies of each Session's task files, Role results, attachments and Handoff files.

_Avoid_ Server, trouped and Daemon.

**CLI Profile**

A launch configuration for `claude`, `codex` or `agy` with model parameters and flags. A Manager or Role using the profile runs on the Machine bound by `machineId`, defaulting to the current Project's primary Machine. CLI Profiles exclude HTTP API keys.

_Avoid_ Model Endpoint and API Config.

**Skill Pack**

A source of reusable Skills, either a directory containing `SKILL.md` or a repository with multiple Skills. Sync the whole pack or expand it to manage individual Skills.

_Avoid_ Skill Bundle and Extension.

**Machine Profile**

A collection of Skills for a class of Machines such as headless development systems or local desktops. Apply it to bring a new Machine into line with the intended environment.

_Avoid_ Preset and Template.

**Plugin**

An external integration requiring setup and often OAuth or token authorization, such as GitLab, Linear, GitHub, Feishu or Sentry. Qualify packages specific to a CLI with its name, such as "Claude plugin".

_Avoid_ Integration and Connector.

**Auth Broker**

Centralized Plugin authorization on the control plane. Agents on multiple Machines share a single authorization through the broker. Credentials stay on the control plane.

_Avoid_ Token Sync and SSO.
