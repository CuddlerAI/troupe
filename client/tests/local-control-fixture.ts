import type { LocalControlApi, LocalStatus } from "../src/control-profiles";

export const uninstalled: LocalStatus = {
  host: "studio", installed: false, running: false, hcRunning: false,
  serviceManager: "launchd", serviceName: "ai.troupe.control", trpVersion: "0.1.3",
};

const unexpected = async () => { throw Error("Unexpected local service mutation"); };
export const localApi: LocalControlApi = {
  getLocalStatus: async () => uninstalled,
  selectLocal: unexpected,
  setupLocalControl: unexpected,
  restartLocalControl: unexpected,
  uninstallLocalControl: unexpected,
  installLocalHc: unexpected,
};
