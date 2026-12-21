import type { ArchiveStep } from "./generated/contract";

export const archiveSteps: Record<ArchiveStep, string> = {
  preflight: "Checking folders and PRs",
  copyFiles: "Saving result files",
  stopManager: "Waiting for Manager",
  readConversation: "Reading conversation",
  saveScreens: "Saving terminal screens",
  stopTerminals: "Stopping terminals",
  checkDirectories: "Verifying idle folders",
  cleanup: "Cleaning up folders and branches",
  finalize: "Finalizing",
};
