import type { RpcMethods } from "./generated/contract";

export class RpcError extends Error {
  constructor(message: string, readonly code?: number, readonly data?: unknown) { super(message); }
}

export function request<M extends keyof RpcMethods>(
  id: number,
  method: M,
  params: RpcMethods[NoInfer<M>]["params"],
) {
  return { jsonrpc: "2.0" as const, id, method, params };
}
