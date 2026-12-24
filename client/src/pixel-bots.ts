export const botHeads = {
  user: {
    face: "M4 0h6M3 1h8",
    body: "M3 2h8",
  },
  manager: {
    body: "M3 0h8M2 1h2M10 1h2M2 2h1M11 2h1",
    face: "M5 1h4M4 2h6",
  },
  rd: {
    body: "M3 0h8M2 1h2M10 1h2M2 2h1M11 2h1",
    face: "M4 1h6M3 2h8",
  },
  review: {
    inspection: "M5 0h4M7 2h2",
    body: "M3 1h8M2 2h1M11 2h1",
    face: "M3 2h4M9 2h2",
  },
  expert: {
    handoff: "M3 0h8",
    body: "M2 1h1M11 1h1M2 2h1M11 2h1",
    face: "M3 1h8M3 2h1M6 2h2M10 2h1",
    tool: "M4 2h2M8 2h2",
  },
  core: {
    success: "M6 0h2",
    shell: "M3 1h8M2 2h1M11 2h1",
    panel: "M3 2h8",
  },
} as const;

export const botFrames = {
  idle: [
    {
      body: "M2 3h1M11 3h1M2 4h1M11 4h1M4 5h6M2 6h10M2 7h2M10 7h2M2 8h2M10 8h2M3 9h8M4 10h2M8 10h2",
      face: "M3 3h1M5 3h4M10 3h1M3 4h8",
      eyes: "M4 3h1M9 3h1",
      panel: "M4 7h6M4 8h6",
    },
    {
      body: "M2 3h1M11 3h1M2 4h1M11 4h1M3 5h8M2 6h10M2 7h2M10 7h2M2 8h2M10 8h2M3 9h8M3 10h3M8 10h3",
      face: "M3 3h1M5 3h4M10 3h1M3 4h8",
      eyes: "M4 3h1M9 3h1",
      panel: "M4 7h6M4 8h6",
    },
  ],
  typing: [
    {
      body: "M2 3h1M11 3h1M2 4h1M11 4h1M4 5h6M1 6h12M1 7h1M3 7h1M10 7h1M12 7h1M4 10h2M8 10h2",
      face: "M3 3h1M5 3h4M10 3h1M3 4h8",
      eyes: "M4 3h1M9 3h1",
      success: "M12 5h1",
      panel: "M4 7h6M4 9h6",
      tool: "M3 8h8M3 9h1M10 9h1",
    },
    {
      body: "M2 3h1M11 3h1M2 4h1M11 4h1M4 5h6M1 6h12M3 7h1M10 7h1M1 8h1M12 8h1M4 10h2M8 10h2",
      face: "M3 3h2M6 3h2M9 3h2M3 4h8",
      eyes: "M5 3h1M8 3h1",
      success: "M1 5h1",
      panel: "M4 7h6M4 9h6",
      tool: "M3 8h8M3 9h1M10 9h1",
    },
  ],
  rework: [
    {
      body: "M2 3h1M11 3h1M2 4h1M11 4h1M4 5h6M1 6h12M1 7h1M3 7h1M10 7h1M12 7h1M4 10h2M8 10h2",
      face: "M3 3h1M5 3h4M10 3h1M3 4h8",
      rework: "M4 3h1M9 3h1M4 7h6M3 8h8M3 9h1M10 9h1",
      spark: "M12 5h1",
      panel: "M4 9h6",
    },
    {
      body: "M2 3h1M11 3h1M2 4h1M11 4h1M4 5h6M1 6h12M3 7h1M10 7h1M1 8h1M12 8h1M4 10h2M8 10h2",
      face: "M3 3h2M6 3h2M9 3h2M3 4h8",
      rework: "M5 3h1M8 3h1M4 7h6M3 8h8M3 9h1M10 9h1",
      spark: "M1 5h1",
      panel: "M4 9h6",
    },
  ],
  carrying: [
    {
      body: "M2 3h1M11 3h1M2 4h1M11 4h1M3 5h8M1 6h2M11 6h2M1 7h2M11 7h2M3 9h8M3 10h2M9 10h2",
      face: "M3 3h1M5 3h4M10 3h1M3 4h8M4 7h6",
      eyes: "M4 3h1M9 3h1",
      tool: "M3 6h8M3 7h1M10 7h1M3 8h8",
    },
    {
      body: "M2 3h1M11 3h1M2 4h1M11 4h1M2 5h10M1 6h2M11 6h2M1 7h2M11 7h2M3 9h8M4 10h2M8 10h2",
      face: "M3 3h1M5 3h4M10 3h1M3 4h8M4 7h6",
      eyes: "M4 3h1M9 3h1",
      tool: "M3 6h8M3 7h1M10 7h1M3 8h8",
    },
  ],
  inspecting: [
    {
      body: "M2 3h1M11 3h1M2 4h1M11 4h1M4 5h6M2 6h8M2 7h2M2 8h2M10 8h1M3 9h8M4 10h2M8 10h2",
      face: "M3 3h1M5 3h4M10 3h1M3 4h8",
      eyes: "M4 3h1M9 3h1",
      inspection: "M11 5h2M10 6h1M13 6h1M10 7h1M13 7h1M11 8h2M12 9h1",
      panel: "M4 7h6M4 8h6",
    },
    {
      body: "M2 3h1M11 3h1M2 4h1M11 4h1M4 5h6M2 6h8M2 7h2M2 8h2M10 8h1M3 9h8M4 10h2M8 10h2",
      face: "M3 3h2M6 3h2M9 3h2M3 4h8",
      eyes: "M5 3h1M8 3h1",
      inspection: "M12 5h2M11 6h1M13 6h1M11 7h3",
      panel: "M4 7h6M4 8h6",
    },
  ],
  blocked: [
    {
      inspection: "M5 0h4M5 1h1M8 1h1M5 2h4",
      spark: "M6 1h2",
      body: "M2 3h1M11 3h1M2 4h1M11 4h1M1 5h1M4 5h6M12 5h1M1 6h12M3 7h1M10 7h1M3 8h8M4 9h2M8 9h2",
      face: "M3 3h1M5 3h4M10 3h1M3 4h8",
      eyes: "M4 3h1M9 3h1",
      panel: "M4 7h6",
    },
    {
      inspection: "M6 0h2",
      spark: "M6 1h2",
      body: "M2 3h1M11 3h1M2 4h1M11 4h1M1 5h1M4 5h6M12 5h1M1 6h12M3 7h1M10 7h1M3 8h8M4 9h2M8 9h2",
      face: "M3 3h1M5 3h4M10 3h1M3 4h8",
      eyes: "M4 3h1M9 3h1",
      panel: "M4 7h6",
    },
  ],
  handoff: [
    {
      body: "M2 3h1M11 3h1M2 4h1M11 4h1M4 5h6M2 6h9M2 7h2M10 7h2M2 8h2M10 8h2M3 9h8M4 10h2M8 10h2",
      face: "M3 3h1M5 3h4M10 3h1M3 4h8",
      eyes: "M4 3h1M9 3h1",
      handoff: "M12 5h2M11 6h2",
      panel: "M4 7h6M4 8h6",
    },
    {
      body: "M2 3h1M11 3h1M2 4h1M11 4h1M4 5h6M2 6h9M2 7h2M10 7h2M2 8h2M10 8h2M3 9h8M4 10h2M8 10h2",
      face: "M3 3h1M5 3h4M10 3h1M3 4h8",
      eyes: "M4 3h1M9 3h1",
      highlight: "M11 5h2",
      handoff: "M11 6h2M12 7h1",
      panel: "M4 7h6M4 8h6",
    },
  ],
  discussing: [
    {
      body: "M2 3h1M11 3h1M2 4h1M11 4h1M4 5h6M11 5h2M2 6h10M2 7h2M10 7h2M2 8h2M10 8h2M3 9h8M4 10h2M8 10h2",
      face: "M3 3h1M5 3h4M10 3h1M3 4h8",
      eyes: "M4 3h1M9 3h1",
      panel: "M4 7h6M4 8h6",
    },
    {
      body: "M2 3h1M11 3h1M2 4h1M11 4h1M4 5h6M12 5h1M2 6h10M2 7h2M10 7h2M2 8h2M10 8h2M3 9h8M4 10h2M8 10h2",
      face: "M3 3h1M5 3h4M10 3h1M3 4h3M7 4h4",
      eyes: "M4 3h1M9 3h1M6 4h1",
      panel: "M4 7h6M4 8h6",
    },
  ],
  done: [
    {
      body: "M2 3h1M11 3h1M2 4h1M11 4h1M1 5h1M4 5h6M12 5h1M1 6h12M3 7h1M10 7h1M3 8h8M4 9h2M8 9h2M3 10h2M9 10h2",
      face: "M3 3h1M5 3h4M10 3h1M3 4h8",
      eyes: "M4 3h1M9 3h1",
      panel: "M4 7h6",
      success: "M12 7h1M11 8h1M13 8h1",
    },
    {
      body: "M2 3h1M11 3h1M2 4h1M11 4h1M0 5h1M4 5h6M13 5h1M1 6h12M3 7h1M10 7h1M3 8h8M4 9h2M8 9h2M4 10h2M8 10h2",
      face: "M3 3h1M5 3h4M10 3h1M3 4h8",
      eyes: "M4 3h1M9 3h1",
      panel: "M4 7h6",
      success: "M11 7h1M12 8h1",
    },
  ],
} as const;

export type BotPose = keyof typeof botFrames;
