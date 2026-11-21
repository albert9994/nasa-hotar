"use client";
// Error boundary of the /app workspace. A render error in one panel is caught by <PanelBoundary> first; this is the net under it
// (the shell itself, the boot sequence). The /app layout has no i18n provider, so the stored locale is used.
import { useEffect } from "react";
import { useT } from "@/lib/i18n";

export default function AppError({ error, retry }: { error: unknown; retry: () => void }) {
  const t = useT();
  useEffect(() => { console.error("[app-error]", error); }, [error]);
  return (
    <main role="alert" className="mx-auto flex min-h-[60dvh] max-w-md flex-col items-center justify-center gap-3 p-6 text-center">
      <h1 className="display text-2xl">{t("common.page_error_title")}</h1>
      <p className="text-sm text-fg-muted">{t("common.page_error_body")}</p>
      <button type="button" onClick={() => retry()} className="h-10 rounded-full bg-primary px-5 text-sm font-medium text-primary-fg hover:bg-primary-hover">{t("common.retry")}</button>
    </main>
  );
}
