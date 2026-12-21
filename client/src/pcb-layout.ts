import type { BoardRoleState } from "./generated/contract";
import type { BoardRoleTarget } from "./task-board-view";

export interface PcbRole {
  roleId: string;
  roleName: string;
  paneId?: string;
  name?: string;
  count?: number;
  state: BoardRoleState | "offline" | "standby";
}

export interface PcbChip {
  id: string;
  kind: "user" | "manager" | "role";
  name: string;
  state: PcbRole["state"];
  members: readonly PcbRole[];
  target?: BoardRoleTarget;
  x: number;
  y: number;
  width: number;
  height: number;
}

type ChipContent = Omit<PcbChip, "x" | "y" | "width" | "height">;

const width = 124;
const height = 86;
const gutter = 48;
const rowGap = 58;
const marginX = 28;
const marginY = 38;

function roleChip(member: PcbRole): ChipContent {
  const name = member.name || member.roleName;
  return {
    id: member.paneId ? "pane:" + member.paneId : "slot:" + member.roleId,
    kind: "role",
    name: member.count && member.count > 1 ? name + " ×" + member.count : name,
    state: member.state,
    members: [member],
    target: member.paneId ? { kind: "instance", paneId: member.paneId } : { kind: "idle-role", roleId: member.roleId },
  };
}

function roleChips(roles: readonly PcbRole[]): ChipContent[] {
  const instances = roles.filter(role => role.paneId);
  if (instances.length <= 12) return roles.map(roleChip);
  const byRole = new Map<string, PcbRole[]>();
  for (const instance of instances) {
    const group = byRole.get(instance.roleId);
    if (group) group.push(instance);
    else byRole.set(instance.roleId, [instance]);
  }
  const chips: ChipContent[] = [];
  for (const role of roles) {
    const group = byRole.get(role.roleId);
    if (!role.paneId || !group || group.length < 3) {
      chips.push(roleChip(role));
    } else if (group[0] === role) {
      const priority: PcbRole["state"][] = ["blocked", "switching", "working", "offline", "unknown", "idle", "done", "closed"];
      const aggregate = priority.find(state => group.some(member => member.state === state));
      chips.push({
        id: "group:" + role.roleId, kind: "role", members: group,
        name: role.roleName + " ×" + group.length, state: aggregate ?? "standby",
        target: { kind: "role-grid", roleId: role.roleId },
      });
    }
  }
  return chips;
}

export function layoutPcb(roles: readonly PcbRole[]) {
  const workers = roleChips(roles);
  const columns = workers.length <= 6 ? 2 : 3;
  const rows = Math.max(1, Math.ceil(workers.length / columns));
  const boardHeight = marginY * 2 + rows * height + (rows - 1) * rowGap;
  const contents: ChipContent[] = [
    { id: "user", kind: "user", name: "USER", state: "idle", members: [] },
    { id: "manager", kind: "manager", name: "MANAGER", state: "idle", members: [] },
    ...workers,
  ];
  const chips: PcbChip[] = contents.map((chip, index) => ({
    ...chip,
    x: marginX + (index < 2 ? index : 2 + (index - 2) % columns) * (width + gutter),
    y: index < 2 ? (boardHeight - height) / 2 : marginY + Math.floor((index - 2) / columns) * (height + rowGap),
    width, height,
  }));
  const usedColumns = Math.min(workers.length, columns) + 2;
  return { width: marginX * 2 + usedColumns * width + (usedColumns - 1) * gutter, height: boardHeight, chips };
}

interface Point { x: number; y: number }

function chamfer(points: Point[]): Point[] {
  const corners = points.filter((point, index) => index === 0 || point.x !== points[index - 1].x || point.y !== points[index - 1].y);
  const path = [corners[0]];
  for (let i = 1; i < corners.length - 1; i++) {
    const a = corners[i - 1], b = corners[i], c = corners[i + 1];
    if ((a.x === b.x && b.x === c.x) || (a.y === b.y && b.y === c.y)) continue;
    const trim = Math.min(9, Math.floor((Math.abs(a.x - b.x) + Math.abs(a.y - b.y)) / 2),
      Math.floor((Math.abs(b.x - c.x) + Math.abs(b.y - c.y)) / 2));
    path.push({ x: b.x + Math.sign(a.x - b.x) * trim, y: b.y + Math.sign(a.y - b.y) * trim },
      { x: b.x + Math.sign(c.x - b.x) * trim, y: b.y + Math.sign(c.y - b.y) * trim });
  }
  path.push(corners[corners.length - 1]);
  return path;
}

export function routePcbTrace(from: PcbChip, to: PcbChip, lane = 0, laneCount = 1): Point[] {
  const offset = Math.round(24 * ((lane + 1) / (laneCount + 1) - 0.5));
  const startY = from.y + from.height / 2 + offset, endY = to.y + to.height / 2 + offset;
  const point = (x: number, y: number) => ({ x, y });
  if (from.id === to.id) {
    const gap = 13 + Math.round(offset / 2);
    const left = from.x - gap, right = from.x + from.width + gap;
    const top = from.y - gap, bottom = from.y + from.height + gap;
    return chamfer([
      point(from.x + from.width, startY - 5), point(right, startY - 5), point(right, top), point(left, top),
      point(left, bottom), point(right, bottom), point(right, startY + 5), point(from.x + from.width, startY + 5),
    ]);
  }
  if (from.x === to.x) {
    const edge = from.x, track = edge - gutter / 2 + offset;
    return chamfer([point(edge, startY), point(track, startY), point(track, endY), point(edge, endY)]);
  }
  const direction = Math.sign(to.x - from.x);
  const startX = direction > 0 ? from.x + from.width : from.x;
  const endX = direction > 0 ? to.x : to.x + to.width;
  const start = point(startX, startY), end = point(endX, endY);
  const firstTrack = startX + direction * gutter / 2 + offset;
  if (Math.abs(startX - endX) === gutter) {
    return chamfer([start, point(firstTrack, startY), point(firstTrack, endY), end]);
  }
  const rowY = to.kind === "role" ? to.y : from.y;
  const topBus = from.kind === "user" || to.kind === "user" || rowY === marginY;
  const bus = (topBus ? marginY / 2 : rowY - rowGap / 2) + offset;
  const lastTrack = endX - direction * gutter / 2 + offset;
  return chamfer([start, point(firstTrack, startY), point(firstTrack, bus), point(lastTrack, bus),
    point(lastTrack, endY), end]);
}
