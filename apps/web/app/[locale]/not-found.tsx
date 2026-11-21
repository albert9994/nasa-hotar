// Rendered when a page under /ro or /en calls notFound().
import Link from "next/link";

export default function LocaleNotFound() {
  return (
    <main className="mx-auto flex min-h-[60dvh] max-w-md flex-col items-center justify-center gap-3 p-6 text-center">
      <h1 className="display text-2xl">Pagina nu a fost găsită · Page not found</h1>
      <p className="text-sm text-fg-muted">Pagina căutată nu există sau a fost mutată. · The page you are looking for does not exist or has moved.</p>
      <Link href="/" className="inline-flex h-10 items-center rounded-full bg-primary px-5 text-sm font-medium text-primary-fg hover:bg-primary-hover">Hotar</Link>
    </main>
  );
}
