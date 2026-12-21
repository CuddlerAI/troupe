import type { BoardPlacement } from "./generated/contract";

export const placementActions = [
  { label: "Move up", field: "y", step: -1 },
  { label: "Move down", field: "y", step: 1 },
  { label: "Move left", field: "x", step: -1 },
  { label: "Move right", field: "x", step: 1 },
  { label: "Wider", field: "w", step: 1 },
  { label: "Narrower", field: "w", step: -1 },
  { label: "Taller", field: "h", step: 1 },
  { label: "Shorter", field: "h", step: -1 },
] as const;

const columns = 4;
const lastRow = 0xffffffff;

function cell(tile: BoardPlacement) {
  return tile.y * columns + tile.x;
}

export function readingOrder(layout: BoardPlacement[]) {
  return [...layout].sort((a, b) => cell(a) - cell(b));
}

function overlaps(a: BoardPlacement, b: BoardPlacement) {
  return a.widgetId !== b.widgetId && a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
}

function withinBoard(tile: BoardPlacement) {
  return tile.x >= 0 && tile.y >= 0 && tile.y <= lastRow && tile.w >= 1 && tile.x + tile.w <= columns && tile.h >= 1 && tile.h <= 2;
}

export function fitsBoard(tile: BoardPlacement, layout: BoardPlacement[]) {
  return withinBoard(tile) && !layout.some(other => overlaps(tile, other));
}

function replaceTiles(layout: BoardPlacement[], tiles: BoardPlacement[]) {
  const changed = new Map(tiles.map(tile => [tile.widgetId, tile]));
  return layout.map(tile => changed.get(tile.widgetId) ?? tile);
}

export function stepPlacement(tile: BoardPlacement, layout: BoardPlacement[], { field, step }: typeof placementActions[number]) {
  const next = { ...tile, [field]: tile[field] + step };
  if (!withinBoard(next)) return null;
  const blockers = layout.filter(other => overlaps(next, other));
  if (!blockers.length) return replaceTiles(layout, [next]);
  if (blockers.length !== 1 || (field !== "x" && field !== "y")) return null;
  const neighbor = blockers[0];
  const size = field === "x" ? "w" : "h";
  const moved = { ...tile, [field]: tile[field] + step * neighbor[size] };
  const shifted = { ...neighbor, [field]: neighbor[field] - step * tile[size] };
  const swapped = replaceTiles(layout, [moved, shifted]);
  return fitsBoard(moved, swapped) && fitsBoard(shifted, swapped) ? swapped : null;
}

function atCell(tile: BoardPlacement, slot: number): BoardPlacement {
  return { ...tile, x: slot % columns, y: Math.floor(slot / columns) };
}

function firstFit(tile: BoardPlacement, occupied: BoardPlacement[], start: number, end: number) {
  if (cell(tile) >= start && cell(tile) < end && fitsBoard(tile, occupied)) return tile;
  for (let slot = start; slot < end; slot++) {
    const next = atCell(tile, slot);
    if (fitsBoard(next, occupied)) return next;
  }
  return null;
}

function swapWithinGap(first: BoardPlacement, second: BoardPlacement, occupied: BoardPlacement[], start: number, end: number) {
  const anchor = cell(first);
  for (let distance = 0; anchor + distance < end || anchor - distance >= start; distance++) {
    for (const slot of distance ? [anchor + distance, anchor - distance] : [anchor]) {
      if (slot < start || slot >= end) continue;
      const leading = atCell(second, slot);
      if (!fitsBoard(leading, occupied)) continue;
      const trailing = firstFit(atCell(first, cell(second)), [...occupied, leading], slot + 1, end);
      if (trailing) return [leading, trailing];
    }
  }
  return null;
}

export function reorderPlacement(tile: BoardPlacement, layout: BoardPlacement[], step: -1 | 1) {
  const order = readingOrder(layout);
  const index = order.findIndex(item => item.widgetId === tile.widgetId);
  if (index < 0 || !order[index + step]) return null;
  const first = Math.min(index, index + step);
  const [a, b] = order.slice(first, first + 2);
  const before = order.slice(0, first);
  const after = order.slice(first + 2);
  const start = before.length ? cell(before[before.length - 1]) + 1 : 0;
  const end = (lastRow + 1) * columns;
  const limit = after.length ? cell(after[0]) : end;
  const swapped = swapWithinGap(a, b, [...before, ...after], start, limit);
  if (swapped) return replaceTiles(layout, swapped);

  let cursor = cell(a);
  const placed = [...before];
  for (const item of [atCell(b, cell(a)), atCell(a, cell(b)), ...after]) {
    const next = firstFit(item, placed, cursor, end);
    if (!next) return null;
    placed.push(next);
    cursor = cell(next) + 1;
  }
  return replaceTiles(layout, placed);
}
