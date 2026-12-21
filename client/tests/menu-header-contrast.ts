export function menuHeaderContrast(el: Element) {
  const menu = el.closest('[role="menu"]');
  if (!menu || el.closest('button, [role="menuitem"]') || el.getAttribute("role") !== "presentation") return 0;
  const style = window.getComputedStyle(el);
  if (style.opacity !== "1") return 0;
  function luminance(color: string) {
    const channels = color.startsWith("#")
      ? color.slice(1).match(/../g)?.map(value => parseInt(value, 16))
      : color.match(/[\d.]+/g)?.map(Number);
    const [r, g, b] = (channels ?? []).map(value => {
      const c = value / 255;
      return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
    });
    return r * 0.2126 + g * 0.7152 + b * 0.0722;
  }
  const text = luminance(style.color);
  const background = luminance(window.getComputedStyle(menu).backgroundColor);
  return (Math.max(text, background) + 0.05) / (Math.min(text, background) + 0.05);
}
