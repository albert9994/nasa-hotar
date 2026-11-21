// Shown while the /app workspace route loads.
export default function AppLoading() {
  return <div role="status" aria-live="polite" className="grid min-h-dvh place-items-center bg-bg text-sm text-fg-muted"><span className="animate-pulse">…</span></div>;
}
