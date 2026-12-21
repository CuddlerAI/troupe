import type { ApplyImport, Entity, ImportCandidate, Machine, Project, ProjectPrefill, Role } from "../src/generated/contract";
import { FakeControl, FakeRpcError } from "./fake-control";

export type FakeFile = { text: string; prefill?: ProjectPrefill };

export function importScenario(files: Record<string, FakeFile>) {
  const control = new FakeControl();
  const publish = (entity: Entity) => control.emit({ kind: "domainChanged", change: { operation: "upsert", entity } });
  const roles: Role[] = [];
  const projects: Project[] = [];
  const failures = new Map<string, string>();
  let next = 0;
  const absolutePaths = (text: string) => [...new Set(text.match(/(?<![\w/.:~-])(?:~\/|\/(?!\/))[^\s`'"()<>]*/g) ?? [])];
  const invalid = (message: string) => new FakeRpcError(message, -32602);
  const local = (machineId?: string | null) => !machineId || machineId === "machine:control";

  control.handle("config.previewImport", source => {
    if (source.content != null) return [{
      source: { machineId: source.machineId ?? null, path: source.path },
      absolutePaths: absolutePaths(source.content),
      linkAllowed: false,
      suggestedTarget: { kind: "role", name: source.path.split("/").pop()!.replace(/\.md$/i, "") },
      projectFields: {},
    }];
    const found = Object.keys(files).filter(path => path === source.path || path.startsWith(source.path.replace(/\/?$/, "/"))).sort();
    if (!found.length) throw invalid(`Cannot read import path ${source.path}`);
    return found.map((path): ImportCandidate => ({
      source: { machineId: source.machineId ?? null, path },
      absolutePaths: absolutePaths(files[path].text),
      linkAllowed: local(source.machineId),
      suggestedTarget: { kind: "role", name: path.split("/").pop()!.replace(/\.md$/i, "") },
      projectFields: files[path].prefill ?? {},
    }));
  });

  control.handle("project.create", config => {
    const project: Project = { id: `project:new${++next}`, hostingAccess: "unknown", config };
    projects.push(project);
    publish({ resource: "project", value: project });
    return project;
  });

  control.handle("config.import", (input: ApplyImport) => {
    const failure = failures.get(input.source.path);
    if (failure) throw invalid(failure);
    const changesLinks = input.mode === "link" || input.target.kind === "projectRules";
    if (changesLinks && control.importLinksProblem) throw invalid(control.importLinksProblem);
    if (input.mode === "link" && (input.source.content != null || !local(input.source.machineId))) throw invalid("Only files on the control plane host can be linked");
    let content = input.source.content ?? files[input.source.path].text;
    for (const [from, to] of Object.entries(input.pathReplacements)) content = content.split(from).join(to);
    const link = input.mode === "link" ? { originalPath: input.source.path, status: "intact" as const } : null;
    if (input.target.kind === "role") {
      const role: Role = { id: `role:imported${++next}`, config: { name: input.target.name, instructions: content, writesCode: true }, sourceLink: link };
      roles.push(role);
      publish({ resource: "role", value: role });
      return { resource: "role", id: role.id };
    }
    const { projectId } = input.target;
    const index = projects.findIndex(project => project.id === projectId);
    if (index < 0) throw invalid("Unknown Project");
    projects[index] = { ...projects[index], config: { ...projects[index].config, rules: content }, rulesLink: link };
    publish({ resource: "project", value: projects[index] });
    return { resource: "project", id: projectId };
  });

  return {
    control,
    roles,
    projects,
    failures,
    imports: () => control.requests.filter(request => request.method === "config.import").map(request => request.params.input),
    addProject(name: string, rules = "") {
      const project: Project = { id: `project:${name}`, hostingAccess: "ready", config: { name, repository: name, hostingUrl: "",
        integrationBranch: "main", primaryMachineId: "machine:control", worktreeRoot: "/worktrees", rules, repositories: [] } };
      projects.push(project);
      publish({ resource: "project", value: project });
      return project;
    },
    addMachine(machine: Pick<Machine, "id" | "config" | "address">) {
      publish({ resource: "machine", value: { ...machine, connection: "online", setup: { kind: "ready" }, hcVersionStatus: "supported",
        cliHealth: [], toolHealth: [] } });
    },
    breakLink(id: string, status: "broken" | "replaced") {
      const role = roles.find(role => role.id === id);
      if (role?.sourceLink) return publish({ resource: "role", value: { ...role, sourceLink: { ...role.sourceLink, status } } });
      const project = projects.find(project => project.id === id)!;
      publish({ resource: "project", value: { ...project, rulesLink: { ...project.rulesLink!, status } } });
    },
  };
}
