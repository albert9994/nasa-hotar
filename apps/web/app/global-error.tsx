"use client";
// Last-resort boundary for errors in a root layout. It renders its own <html>/<body> and does NOT get the global styles or i18n
// providers, so it is plain inline-styled and bilingual.
import { useEffect } from "react";

export default function GlobalError({ error, retry }: { error: unknown; retry: () => void }) {
  useEffect(() => { console.error("[global-error]", error); }, [error]);
  return (
    <html lang="ro">
      <body style={{ margin: 0, minHeight: "100dvh", display: "grid", placeItems: "center", background: "#f7f6f1", color: "#111a15", fontFamily: "system-ui, sans-serif" }}>
        <main style={{ maxWidth: 440, padding: 24, textAlign: "center" }}>
          <h1 style={{ fontSize: 24, margin: "0 0 8px" }}>Ceva nu a mers / Something went wrong</h1>
          <p style={{ margin: "0 0 16px", color: "#59635c" }}>
            Pagina a întâmpinat o eroare neașteptată. / The page hit an unexpected error.
          </p>
          <button type="button" onClick={() => retry()} style={{ height: 40, padding: "0 20px", borderRadius: 999, border: 0, background: "#1f5135", color: "#fff", fontSize: 14, cursor: "pointer" }}>
            Încearcă din nou / Try again
          </button>
        </main>
      </body>
    </html>
  );
}
