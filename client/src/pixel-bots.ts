export const botHeads = {
  user: {
    "#f1f5f9": "M4 0h6M3 1h8",
    "currentColor": "M3 2h8",
  },
  manager: {
    "currentColor": "M3 0h8M2 1h2M10 1h2M2 2h1M11 2h1",
    "#f1f5f9": "M5 1h4M4 2h6",
  },
  rd: {
    "currentColor": "M3 0h8M2 1h2M10 1h2M2 2h1M11 2h1",
    "#f1f5f9": "M4 1h6M3 2h8",
  },
  review: {
    "#f59e0b": "M5 0h4M7 2h2",
    "currentColor": "M3 1h8M2 2h1M11 2h1",
    "#f1f5f9": "M3 2h4M9 2h2",
  },
  expert: {
    "#a78bfa": "M3 0h8",
    "currentColor": "M2 1h1M11 1h1M2 2h1M11 2h1",
    "#f1f5f9": "M3 1h8M3 2h1M6 2h2M10 2h1",
    "#38bdf8": "M4 2h2M8 2h2",
  },
  core: {
    "#34d399": "M6 0h2",
    "#cbd5e1": "M3 1h8M2 2h1M11 2h1",
    "#1e293b": "M3 2h8",
  },
} as const;

export const botFrames = {
  idle: [
    {
      "currentColor": "M2 3h1M11 3h1M2 4h1M11 4h1M4 5h6M2 6h10M2 7h2M10 7h2M2 8h2M10 8h2M3 9h8M4 10h2M8 10h2",
      "#f1f5f9": "M3 3h1M5 3h4M10 3h1M3 4h8",
      "#090d16": "M4 3h1M9 3h1",
      "#1e293b": "M4 7h6M4 8h6",
    },
    {
      "currentColor": "M2 3h1M11 3h1M2 4h1M11 4h1M3 5h8M2 6h10M2 7h2M10 7h2M2 8h2M10 8h2M3 9h8M3 10h3M8 10h3",
      "#f1f5f9": "M3 3h1M5 3h4M10 3h1M3 4h8",
      "#090d16": "M4 3h1M9 3h1",
      "#1e293b": "M4 7h6M4 8h6",
    },
  ],
  typing: [
    {
      "currentColor": "M2 3h1M11 3h1M2 4h1M11 4h1M4 5h6M1 6h12M1 7h1M3 7h1M10 7h1M12 7h1M4 10h2M8 10h2",
      "#f1f5f9": "M3 3h1M5 3h4M10 3h1M3 4h8",
      "#090d16": "M4 3h1M9 3h1",
      "#34d399": "M12 5h1",
      "#1e293b": "M4 7h6M4 9h6",
      "#38bdf8": "M3 8h8M3 9h1M10 9h1",
    },
    {
      "currentColor": "M2 3h1M11 3h1M2 4h1M11 4h1M4 5h6M1 6h12M3 7h1M10 7h1M1 8h1M12 8h1M4 10h2M8 10h2",
      "#f1f5f9": "M3 3h2M6 3h2M9 3h2M3 4h8",
      "#090d16": "M5 3h1M8 3h1",
      "#34d399": "M1 5h1",
      "#1e293b": "M4 7h6M4 9h6",
      "#38bdf8": "M3 8h8M3 9h1M10 9h1",
    },
  ],
  rework: [
    {
      "currentColor": "M2 3h1M11 3h1M2 4h1M11 4h1M4 5h6M1 6h12M1 7h1M3 7h1M10 7h1M12 7h1M4 10h2M8 10h2",
      "#f1f5f9": "M3 3h1M5 3h4M10 3h1M3 4h8",
      "#fb7185": "M4 3h1M9 3h1M4 7h6M3 8h8M3 9h1M10 9h1",
      "#fde047": "M12 5h1",
      "#1e293b": "M4 9h6",
    },
    {
      "currentColor": "M2 3h1M11 3h1M2 4h1M11 4h1M4 5h6M1 6h12M3 7h1M10 7h1M1 8h1M12 8h1M4 10h2M8 10h2",
      "#f1f5f9": "M3 3h2M6 3h2M9 3h2M3 4h8",
      "#fb7185": "M5 3h1M8 3h1M4 7h6M3 8h8M3 9h1M10 9h1",
      "#fde047": "M1 5h1",
      "#1e293b": "M4 9h6",
    },
  ],
  carrying: [
    {
      "currentColor": "M2 3h1M11 3h1M2 4h1M11 4h1M3 5h8M1 6h2M11 6h2M1 7h2M11 7h2M3 9h8M3 10h2M9 10h2",
      "#f1f5f9": "M3 3h1M5 3h4M10 3h1M3 4h8M4 7h6",
      "#090d16": "M4 3h1M9 3h1",
      "#38bdf8": "M3 6h8M3 7h1M10 7h1M3 8h8",
    },
    {
      "currentColor": "M2 3h1M11 3h1M2 4h1M11 4h1M2 5h10M1 6h2M11 6h2M1 7h2M11 7h2M3 9h8M4 10h2M8 10h2",
      "#f1f5f9": "M3 3h1M5 3h4M10 3h1M3 4h8M4 7h6",
      "#090d16": "M4 3h1M9 3h1",
      "#38bdf8": "M3 6h8M3 7h1M10 7h1M3 8h8",
    },
  ],
  inspecting: [
    {
      "currentColor": "M2 3h1M11 3h1M2 4h1M11 4h1M4 5h6M2 6h8M2 7h2M2 8h2M10 8h1M3 9h8M4 10h2M8 10h2",
      "#f1f5f9": "M3 3h1M5 3h4M10 3h1M3 4h8",
      "#090d16": "M4 3h1M9 3h1",
      "#f59e0b": "M11 5h2M10 6h1M13 6h1M10 7h1M13 7h1M11 8h2M12 9h1",
      "#1e293b": "M4 7h6M4 8h6",
    },
    {
      "currentColor": "M2 3h1M11 3h1M2 4h1M11 4h1M4 5h6M2 6h8M2 7h2M2 8h2M10 8h1M3 9h8M4 10h2M8 10h2",
      "#f1f5f9": "M3 3h2M6 3h2M9 3h2M3 4h8",
      "#090d16": "M5 3h1M8 3h1",
      "#f59e0b": "M12 5h2M11 6h1M13 6h1M11 7h3",
      "#1e293b": "M4 7h6M4 8h6",
    },
  ],
  blocked: [
    {
      "#f59e0b": "M5 0h4M5 1h1M8 1h1M5 2h4",
      "#fde047": "M6 1h2",
      "currentColor": "M2 3h1M11 3h1M2 4h1M11 4h1M1 5h1M4 5h6M12 5h1M1 6h12M3 7h1M10 7h1M3 8h8M4 9h2M8 9h2",
      "#f1f5f9": "M3 3h1M5 3h4M10 3h1M3 4h8",
      "#090d16": "M4 3h1M9 3h1",
      "#1e293b": "M4 7h6",
    },
    {
      "#f59e0b": "M6 0h2",
      "#fde047": "M6 1h2",
      "currentColor": "M2 3h1M11 3h1M2 4h1M11 4h1M1 5h1M4 5h6M12 5h1M1 6h12M3 7h1M10 7h1M3 8h8M4 9h2M8 9h2",
      "#f1f5f9": "M3 3h1M5 3h4M10 3h1M3 4h8",
      "#090d16": "M4 3h1M9 3h1",
      "#1e293b": "M4 7h6",
    },
  ],
  handoff: [
    {
      "currentColor": "M2 3h1M11 3h1M2 4h1M11 4h1M4 5h6M2 6h9M2 7h2M10 7h2M2 8h2M10 8h2M3 9h8M4 10h2M8 10h2",
      "#f1f5f9": "M3 3h1M5 3h4M10 3h1M3 4h8",
      "#090d16": "M4 3h1M9 3h1",
      "#a78bfa": "M12 5h2M11 6h2",
      "#1e293b": "M4 7h6M4 8h6",
    },
    {
      "currentColor": "M2 3h1M11 3h1M2 4h1M11 4h1M4 5h6M2 6h9M2 7h2M10 7h2M2 8h2M10 8h2M3 9h8M4 10h2M8 10h2",
      "#f1f5f9": "M3 3h1M5 3h4M10 3h1M3 4h8",
      "#090d16": "M4 3h1M9 3h1",
      "#ffffff": "M11 5h2",
      "#a78bfa": "M11 6h2M12 7h1",
      "#1e293b": "M4 7h6M4 8h6",
    },
  ],
  discussing: [
    {
      "currentColor": "M2 3h1M11 3h1M2 4h1M11 4h1M4 5h6M11 5h2M2 6h10M2 7h2M10 7h2M2 8h2M10 8h2M3 9h8M4 10h2M8 10h2",
      "#f1f5f9": "M3 3h1M5 3h4M10 3h1M3 4h8",
      "#090d16": "M4 3h1M9 3h1",
      "#1e293b": "M4 7h6M4 8h6",
    },
    {
      "currentColor": "M2 3h1M11 3h1M2 4h1M11 4h1M4 5h6M12 5h1M2 6h10M2 7h2M10 7h2M2 8h2M10 8h2M3 9h8M4 10h2M8 10h2",
      "#f1f5f9": "M3 3h1M5 3h4M10 3h1M3 4h3M7 4h4",
      "#090d16": "M4 3h1M9 3h1M6 4h1",
      "#1e293b": "M4 7h6M4 8h6",
    },
  ],
  done: [
    {
      "currentColor": "M2 3h1M11 3h1M2 4h1M11 4h1M1 5h1M4 5h6M12 5h1M1 6h12M3 7h1M10 7h1M3 8h8M4 9h2M8 9h2M3 10h2M9 10h2",
      "#f1f5f9": "M3 3h1M5 3h4M10 3h1M3 4h8",
      "#090d16": "M4 3h1M9 3h1",
      "#1e293b": "M4 7h6",
      "#34d399": "M12 7h1M11 8h1M13 8h1",
    },
    {
      "currentColor": "M2 3h1M11 3h1M2 4h1M11 4h1M0 5h1M4 5h6M13 5h1M1 6h12M3 7h1M10 7h1M3 8h8M4 9h2M8 9h2M4 10h2M8 10h2",
      "#f1f5f9": "M3 3h1M5 3h4M10 3h1M3 4h8",
      "#090d16": "M4 3h1M9 3h1",
      "#1e293b": "M4 7h6",
      "#34d399": "M11 7h1M12 8h1",
    },
  ],
} as const;

export type BotPose = keyof typeof botFrames;
