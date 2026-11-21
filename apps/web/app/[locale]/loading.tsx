// Shown while a page under /ro or /en streams in (navigation between pages).
export default function LocaleLoading() {
  return (
    <div role="status" aria-live="polite" className="grid min-h-[40dvh] place-items-center text-sm text-fg-muted">
      <span className="animate-pulse">…</span>
    </div>
  );
}
