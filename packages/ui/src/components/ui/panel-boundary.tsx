"use client";
// Framework-neutral error boundary for one panel: a render error in a chart or a panel that reads an engine result degrades to a
// small card with a retry button instead of blanking the whole app. Used by the web shell and (via FieldAnalysis) the desktop/mobile roots.
import { Component, type ErrorInfo, type ReactNode } from "react";
import { useT } from "@/lib/i18n";
import { cn } from "@/lib/utils";

function Fallback({ name, error, onRetry, className }: { name?: string; error: Error; onRetry: () => void; className?: string }) {
  const t = useT();
  return (
    <div role="alert" data-panel-error={name} className={cn("rounded-[var(--radius)] border border-line bg-surface p-4 text-sm shadow-[var(--shadow)]", className)}>
      <p className="font-medium text-danger">{t("common.panel_error")}</p>
      <p className="mt-1 break-words text-xs text-fg-muted">{error.message}</p>
      <button type="button" onClick={onRetry} className="mt-3 h-8 rounded-full border border-line-strong px-3 text-xs hover:bg-surface-2">{t("common.retry")}</button>
    </div>
  );
}

interface Props { name?: string; children: ReactNode; className?: string; /** called after the user pressed retry (e.g. to clear a store error) */ onRetry?: () => void }
interface State { error: Error | null }

export class PanelBoundary extends Component<Props, State> {
  state: State = { error: null };
  static getDerivedStateFromError(error: unknown): State {
    return { error: error instanceof Error ? error : new Error(String(error)) };
  }
  componentDidCatch(error: Error, info: ErrorInfo) {
    // keep the failure visible to developers and to any error reporter hooked on console.error
    console.error(`[PanelBoundary${this.props.name ? `:${this.props.name}` : ""}]`, error, info.componentStack);
  }
  retry = () => { this.props.onRetry?.(); this.setState({ error: null }); };
  render() {
    const { error } = this.state;
    if (!error) return this.props.children;
    return <Fallback name={this.props.name} error={error} onRetry={this.retry} className={this.props.className} />;
  }
}
