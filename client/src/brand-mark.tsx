export function BrandMark({ size }: { size?: "sm" | "lg" }) {
  return <span className={size === "lg" ? "brand-mark lg" : "brand-mark"} aria-hidden="true">
    <svg viewBox="0 0 24 24" fill="currentColor" focusable="false" aria-hidden="true">
      <path d="M3.2 4.5H9.1C10.55 4.5 11.45 5.45 11.45 6.95V19.5H8.55V7.85C8.55 7.4 8.2 7.1 7.75 7.1H3.2V4.5Z" />
      <path d="M20.8 4.5H14.9C13.45 4.5 12.55 5.45 12.55 6.95V19.5H15.45V7.85C15.45 7.4 15.8 7.1 16.25 7.1H20.8V4.5Z" />
    </svg>
  </span>;
}
