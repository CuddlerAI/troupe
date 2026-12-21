use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

macro_rules! id {
    ($name:ident, $pattern:literal) => {
        #[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
        pub struct $name(#[schemars(regex(pattern = $pattern))] pub String);
    };
}
id!(ProjectId, "^project:.+$");
id!(ProjectTerminalId, "^pterm:.+$");
id!(ManagerId, "^manager:.+$");
id!(AttachmentId, "^attachment:.+$");
id!(SessionId, "^session:.+$");
id!(WorktreeId, "^wt:.+$");
id!(PaneId, "^pane:.+$");
id!(MachineId, "^machine:.+$");
id!(TeamId, "^team:.+$");
id!(RoleId, "^role:.+$");
id!(CliProfileId, "^cli-profile:.+$");
id!(SkillPackId, "^skill-pack:.+$");
id!(MachineProfileId, "^machine-profile:.+$");
id!(PluginId, "^plugin:.+$");
id!(OrgRegistryId, "^org-registry:.+$");
id!(DispatchId, "^dispatch:.+$");
id!(ShortId, "^[a-z2-7]{1,8}$");
id!(Sequence, "^(0|[1-9][0-9]*)$");
