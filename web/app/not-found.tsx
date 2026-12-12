import Link from "next/link";

export default function NotFound() {
  return (
    <main className="center">
      <div className="panel">
        <h1>Seite nicht gefunden</h1>
        <p className="muted">Diese Adresse gibt es in Claude Call nicht.</p>
        <Link className="button" href="/" style={{ justifySelf: "start" }}>
          Zur Übersicht
        </Link>
      </div>
    </main>
  );
}
