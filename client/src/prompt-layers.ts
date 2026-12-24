import { Parser } from "commonmark";

export function promptLayers(globalRole: string, projectRules: string, projectRoleRules: string) {
  return [
    { name: "1 · Global role", text: globalRole },
    { name: "2 · Project rules", text: projectRules },
    { name: "3 · Project role rules", text: projectRoleRules },
  ];
}

type PromptLayer = ReturnType<typeof promptLayers>[number];

export function composePrompt(layers: PromptLayer[]) {
  return layers.filter(layer => layer.text.trim()).map(layer => layer.text).join("\n\n");
}

function actions(markdown: string) {
  const denied: string[] = [];
  const allowed: string[] = [];
  const items: string[] = [];
  let heading = "";
  let inHeading = false;
  const walker = new Parser().parse(markdown).walker();
  for (let event = walker.next(); event; event = walker.next()) {
    const { node, entering } = event;
    if (node.type === "block_quote" && entering) {
      walker.resumeAt(node, false);
    } else if (node.type === "heading") {
      if (entering) heading = "";
      inHeading = entering && node.level === 2;
    } else if (node.type === "item") {
      if (entering) {
        items.push("");
      } else {
        const action = items.pop()?.trim() ?? "";
        if (heading === "Prohibited actions") denied.push(action);
        if (heading === "Allowed actions") allowed.push(action);
      }
    } else if (node.type === "text" || node.type === "code" || node.type === "code_block") {
      if (inHeading) heading += node.literal;
      else if (items.length) items[items.length - 1] += node.literal;
    }
  }
  return { denied, allowed };
}

export function ruleConflict(layers: PromptLayer[]) {
  const prohibited = new Map<string, string>();
  for (const layer of layers) {
    if (!layer.text.trim()) continue;
    const { denied, allowed } = actions(layer.text);
    for (const rule of denied) {
      if (!prohibited.has(rule)) prohibited.set(rule, layer.name);
    }
    for (const rule of allowed) {
      const source = prohibited.get(rule);
      if (source) return `${layer.name} cannot allow “${rule}” because ${source} prohibits it.`;
    }
  }
  return null;
}
