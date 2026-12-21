const paths = {
  team: "m12 2 9 5-9 5-9-5 9-5Zm-9 10 9 5 9-5M3 17l9 5 9-5",
  local: "M3 5h7l2 2h9v12H3z",
  org: "M4 21V6l10-3v18M14 10h6v11M8 8v1m3-2v1M8 12v1m3-2v1M8 16v1m3-2v1M2 21h20",
  search: "M16 16l5 5M18 10a7 7 0 1 1-14 0 7 7 0 0 1 14 0",
  right: "m9 5 7 7-7 7",
  close: "m6 6 12 12M6 18 18 6",
  share: "M12 14V3m-4 4 4-4 4 4M5 12v7h14v-7",
  plus: "M12 5v14M5 12h14",
  doc: "M5 3h9l5 5v13H5zM14 3v6h5M8 13h8m-8 4h6",
};

export function TemplateIcon({ name, size = 16 }: { name: keyof typeof paths; size?: number }) {
  return <svg aria-hidden="true" width={size} height={size} viewBox="0 0 24 24" fill="none"
    stroke="currentColor" strokeWidth={1.6} strokeLinecap="round" strokeLinejoin="round"><path d={paths[name]} /></svg>;
}
