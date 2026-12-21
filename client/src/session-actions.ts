import type { Notify } from "./toast-stack";
import type { ConfirmAction } from "./confirm-dialog";
import type { ControlClient } from "./control-client";
import type { Session } from "./generated/contract";

export function sessionActions(client: Pick<ControlClient, "call">, confirm: ConfirmAction, session: Session) {
  const { name, id } = session;
  const abandonmentMessage = "This will stop all role terminals and the Manager, close unmerged pull requests, and keep folders with uncommitted changes. The Session will be archived as abandoned.";
  return {
    archiveTask(worktreeId: string, onNotify: Notify) {
      confirm({
        title: `Archive "${name}"?`, confirmLabel: "Archive task",
        message: "This will stop all role terminals and the Manager, clean up the working folders and delivery branches, and make the Session permanently read-only.",
      }, async () => {
        const result = await client.call("worktree.archive", { id: worktreeId });
        if (result.archiveProgress.status === "blocked") onNotify("Archive paused — see the blocker in the conversation", "error");
      });
    },
    abandonTask(worktreeId: string) {
      confirm({ title: `Abandon "${name}"?`, message: abandonmentMessage, confirmLabel: "Abandon task", danger: true },
        () => client.call("worktree.abandon", { id: worktreeId }));
    },
    withdrawWorktree(worktreeId: string) {
      confirm({ title: `Withdraw the Worktree for "${name}"?`, message: abandonmentMessage, confirmLabel: "Withdraw Worktree", danger: true },
        () => client.call("worktree.withdraw", { id: worktreeId }));
    },
    archiveDraft() {
      confirm({
        title: `Archive draft "${name}"?`, confirmLabel: "Archive draft",
        message: "The Manager will stop and this draft Session will become permanently read-only.",
      }, () => client.call("session.archive", { id }));
    },
    deleteDraft() {
      confirm({
        title: `Delete draft "${name}"?`, confirmLabel: "Delete draft", danger: true,
        message: "This will permanently delete the draft Session and its conversation. It cannot be recovered.",
      }, () => client.call("session.delete", { id }));
    },
    deleteArchived() {
      confirm({
        title: `Delete archived Session "${name}"?`, confirmLabel: "Delete archived session", danger: true,
        message: "This will permanently delete the conversation, task board, and archive record. They cannot be recovered.",
      }, () => client.call("session.delete", { id }));
    },
  };
}
