import type { Pane } from "./generated/contract";

function compare<T extends string | bigint>(a: T, b: T) {
  return a < b ? -1 : a > b ? 1 : 0;
}

export function comparePanes(a: Pick<Pane, "name" | "id">, b: Pick<Pane, "name" | "id">) {
  const left = a.name.split(/(\d+)/);
  const right = b.name.split(/(\d+)/);
  for (let i = 0; i < Math.min(left.length, right.length); i++) {
    const order = i % 2 === 0 ? compare(left[i], right[i]) : compare(BigInt(left[i]), BigInt(right[i]));
    if (order !== 0) return order;
  }
  return left.length - right.length || compare(a.id, b.id);
}
