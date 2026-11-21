import Link from "next/link";

export default function AppNotFound() {
  return (
    <main className="mx-auto flex min-h-[60dvh] max-w-md flex-col items-center justify-center gap-3 p-6 text-center">
      <h1 className="display text-2xl">Pagina nu a fost găsită · Page not found</h1>
      <Link href="/app" className="inline-flex h-10 items-center rounded-full bg-primary px-5 text-sm font-medium text-primary-fg hover:bg-primary-hover">Hotar</Link>
    </main>
  );
}
