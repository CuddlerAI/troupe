import type { Page } from "playwright-core";

export async function checkUiBaseline(page: Page, label = "UI baseline"): Promise<void> {
  const failures = await page.evaluate(async () => {
    const failures: string[] = [];
    const html = document.documentElement;
    const rootStyle = getComputedStyle(html);
    const token = rootStyle.getPropertyValue("--window-bg").trim();
    const ctx = document.createElement("canvas").getContext("2d", { willReadFrequently: true })!;
    ctx.fillStyle = token;
    const expected = ctx.fillStyle;
    ctx.fillStyle = rootStyle.backgroundColor;
    const theme = html.dataset.theme;
    if (theme !== "light" && theme !== "dark") failures.push("Set data-theme on :root to light or dark before rendering.");
    else if (!rootStyle.colorScheme.split(/\s+/).includes(theme) || !CSS.supports("color", token) || ctx.fillStyle !== expected) {
      failures.push(`:root has color-scheme: ${rootStyle.colorScheme}, background: ${rootStyle.backgroundColor}, --window-bg: ${token}. `
        + `Set color-scheme: ${theme} and background: var(--window-bg) on :root.`);
    }

    const root = document.getElementById("root");
    for (const el of [html, document.body, root]) {
      if (!el) continue;
      const rect = el.getBoundingClientRect();
      const limit = el === root ? Math.min(el.clientWidth, innerWidth) : innerWidth;
      if (el.scrollWidth > limit + 1 || (el === root && (rect.left < -1 || rect.right > innerWidth + 1))) {
        failures.push(`${el === root ? "#root" : el.localName} horizontal overflow: scrollWidth=${el.scrollWidth}, `
          + `bounds=${rect.left}..${rect.right}, viewport=${innerWidth}. Constrain the content width or scroll inside the component.`);
      }
    }

    function selector(el: Element): string {
      const id = el.id ? "#" + CSS.escape(el.id) : "";
      const name = el.localName + id + [...el.classList].map(name => "." + CSS.escape(name)).join("");
      const parent = el.parentElement;
      if (!parent || document.querySelectorAll(name).length === 1) return name;
      return selector(parent) + " > " + name + ":nth-child(" + ([...parent.children].indexOf(el) + 1) + ")";
    }

    for (const el of document.querySelectorAll("*")) {
      const style = getComputedStyle(el);
      if (style.position !== "fixed" || style.pointerEvents === "none"
        || !el.checkVisibility({ opacityProperty: true, visibilityProperty: true })) continue;
      const rect = el.getBoundingClientRect();
      if (rect.width > 0 && rect.height > 0 && style.getPropertyValue("-webkit-app-region") !== "no-drag") {
        failures.push(`${selector(el)} is interactive and fixed. Set -webkit-app-region: no-drag to keep it clickable.`);
      }
    }

    const texts = new Map<Element, Node[]>();
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      const host = node.parentElement;
      if (!host || !node.textContent?.trim() || host.closest('[aria-hidden="true"], :disabled, [aria-disabled="true"], .xterm, svg')) continue;
      const group = texts.get(host) ?? [];
      group.push(node);
      texts.set(host, group);
    }
    if (!texts.size) return failures;

    const entries = await new Promise<IntersectionObserverEntry[]>(resolve => {
      const observer = new IntersectionObserver(entries => {
        observer.disconnect();
        resolve(entries);
      });
      for (const host of texts.keys()) observer.observe(host);
    });

    const range = document.createRange();
    function visibleText(node: Node, clip: DOMRectReadOnly) {
      range.selectNodeContents(node);
      return [...range.getClientRects()].some(rect => Math.max(rect.left, clip.left) < Math.min(rect.right, clip.right)
        && Math.max(rect.top, clip.top) < Math.min(rect.bottom, clip.bottom));
    }

    function backgroundPixel(host: Element) {
      let opacity = 1;
      const layers: CSSStyleDeclaration[] = [];
      for (let el: Element | null = host; el; el = el.parentElement) {
        const style = getComputedStyle(el);
        opacity *= Number(style.opacity);
        if (opacity < 0.99) return;
        if (style.display !== "contents") layers.push(style);
      }
      ctx.clearRect(0, 0, 1, 1);
      for (const layer of layers.reverse()) {
        if (layer.backgroundImage !== "none") ctx.clearRect(0, 0, 1, 1);
        else paint(layer.backgroundColor);
      }
      const pixel = ctx.getImageData(0, 0, 1, 1).data;
      if (pixel[3] === 255) return pixel;
    }

    function paint(color: string) {
      ctx.fillStyle = color;
      ctx.fillRect(0, 0, 1, 1);
    }

    function luminance(pixel: Uint8ClampedArray) {
      const [r, g, b] = Array.from(pixel, channel => {
        const c = channel / 255;
        return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
      });
      return 0.2126 * r + 0.7152 * g + 0.0722 * b;
    }

    for (const { target: host, intersectionRect: clip } of entries) {
      if (!clip.width || !clip.height || !host.checkVisibility({ visibilityProperty: true, contentVisibilityAuto: true })) continue;
      const node = texts.get(host)!.find(node => visibleText(node, clip));
      if (!node) continue;
      const background = backgroundPixel(host);
      if (!background) continue;
      const color = getComputedStyle(host).color;
      paint(color);
      const fg = luminance(ctx.getImageData(0, 0, 1, 1).data);
      const bg = luminance(background);
      const ratio = (Math.max(fg, bg) + 0.05) / (Math.min(fg, bg) + 0.05);
      if (ratio < 4.5) {
        const text = node.textContent!.trim().replace(/\s+/g, " ").slice(0, 60);
        failures.push(`${selector(host)} "${text}" foreground=${color}, background=rgb(${background.slice(0, 3).join(", ")}), `
          + `contrast=${ratio.toFixed(3)}:1. Adjust the foreground or background to reach at least 4.5:1.`);
      }
    }
    return failures;
  });
  if (failures.length) throw new Error(`[${label}] ${failures.join("\n")}`);
}

export async function checkEqualRowCards(
  page: Page,
  containerSelector: string,
  cardSelector: string,
  label: string,
): Promise<void> {
  const failures = await page.evaluate(({ containerSelector, cardSelector }) => {
    const failures: string[] = [];
    const containers = [...document.querySelectorAll(containerSelector)]
      .filter(el => el.checkVisibility({ opacityProperty: true, visibilityProperty: true }));
    if (containers.length === 0) {
      return [`No visible container matched "${containerSelector}". Verify the selector or wait until the container renders.`];
    }
    for (const [containerIndex, container] of containers.entries()) {
      const cards = [...container.querySelectorAll(cardSelector)]
        .filter(el => el.checkVisibility({ opacityProperty: true, visibilityProperty: true }))
        .map(el => el.getBoundingClientRect())
        .filter(rect => rect.width > 0 && rect.height > 0);
      if (cards.length === 0) {
        failures.push(`Container "${containerSelector}" (#${containerIndex + 1}) matched no visible "${cardSelector}" cards.`);
        continue;
      }
      const rows: DOMRect[][] = [];
      for (const rect of [...cards].sort((a, b) => a.top - b.top || a.left - b.left)) {
        const row = rows.find(group => Math.abs(group[0].top - rect.top) <= 2);
        if (row) row.push(rect);
        else rows.push([rect]);
      }
      for (const [rowIndex, row] of rows.entries()) {
        if (row.length < 2) continue;
        const first = row[0];
        const mismatch = row.some(rect => Math.abs(rect.width - first.width) > 1.5 || Math.abs(rect.height - first.height) > 1.5);
        if (!mismatch) continue;
        const sizes = row.map((rect, idx) => `card ${idx + 1}: ${rect.width.toFixed(1)}x${rect.height.toFixed(1)}`).join(", ");
        failures.push(
          `${containerSelector} > ${cardSelector} row ${rowIndex + 1} has unequal sibling card sizes (${sizes}). `
          + "Use repeat(N, minmax(0, 1fr)) and align-items: stretch so sibling cards on the same row match width and height.",
        );
      }
    }
    return failures;
  }, { containerSelector, cardSelector });
  if (failures.length) throw new Error(`[${label}] ${failures.join("\n")}`);
}
