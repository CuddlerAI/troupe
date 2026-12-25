import type { ControlClient } from "./control-client";
import type { BranchListResult, ListBranchesParams } from "./generated/contract";
import { RpcError } from "./rpc";

type BranchState = {
  list?: BranchListResult;
  missing?: string;
  loading: boolean;
  fetch?: boolean;
  manual?: string;
  error?: string;
};

function unavailable(error: unknown) {
  if (!(error instanceof RpcError) || error.code !== -32602 || !error.data ||
    typeof error.data !== "object" || !("kind" in error.data)) return;
  if (error.data.kind === "machineOffline") return "Primary machine is offline";
  if (error.data.kind === "repositoryUnavailable") return "Git repository is unavailable";
}

export class IntegrationBranchStore {
  private state: BranchState = { loading: true };
  private listeners = new Set<() => void>();
  private sequence = 0;
  private changed = false;
  private value = "";
  private timer?: ReturnType<typeof setTimeout>;

  constructor(readonly client: ControlClient, readonly target: ListBranchesParams) {}

  getSnapshot = () => this.state;

  subscribe(value: string, listener: () => void) {
    this.listeners.add(listener);
    this.value = value;
    if (this.listeners.size === 1 && (this.state.loading || !this.state.list?.branches.some(branch => branch.name === value))) {
      if (this.target.repository !== undefined) this.timer = setTimeout(() => void this.load(), 250);
      else void this.load();
    }
    return () => {
      this.listeners.delete(listener);
      if (!this.listeners.size) {
        clearTimeout(this.timer);
        this.sequence++;
      }
    };
  }

  private update(state: BranchState) {
    this.state = state;
    for (const listener of this.listeners) listener();
  }

  created() {
    this.changed = true;
  }

  dismiss() {
    this.sequence++;
    if (this.changed) void this.load();
    else this.update({ list: this.state.list, missing: this.state.missing, loading: false });
  }

  async load(fetch = false) {
    clearTimeout(this.timer);
    this.changed = false;
    const request = ++this.sequence;
    const { list: previous, missing, manual } = this.state;
    this.update({ list: previous, missing, manual, loading: true, fetch });
    try {
      const list = await this.client.call("project.listBranches", fetch ? { ...this.target, fetch } : this.target);
      if (request !== this.sequence) return;
      const present = list.branches.some(branch => branch.name === this.value);
      this.update({ list, missing: present ? undefined : this.value, loading: false });
    } catch (error) {
      if (request !== this.sequence) return;
      const manual = unavailable(error);
      this.update(manual ? { manual, loading: false } : {
        list: previous, missing, loading: false, fetch, error: error instanceof Error ? error.message : "Could not list branches.",
      });
    }
  }
}
