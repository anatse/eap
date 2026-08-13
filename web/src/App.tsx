import { useEffect, useState } from "react";
import { getAccessToken, handleCallback, isAuthenticated, isCallback, login, logout } from "./auth";
import { config } from "./config";
import "./App.css";

interface RepoSummary {
  id: string;
  path: string;
  org_id?: string;
}

function App() {
  const [authed, setAuthed] = useState(isAuthenticated());
  const [error, setError] = useState<string | null>(null);
  const [repos, setRepos] = useState<RepoSummary[] | null>(null);
  const [loading, setLoading] = useState(false);

  // UI-1b's own DoD: "an authenticated call to a real backend route
  // proves the token round-trips." Runs once, on the redirect back from
  // Keycloak (`?code=&state=` present in the URL).
  useEffect(() => {
    if (!isCallback()) return;
    handleCallback()
      .then(() => setAuthed(true))
      .catch((e: unknown) => setError(String(e)));
  }, []);

  async function loadRepos() {
    setLoading(true);
    setError(null);
    try {
      const response = await fetch(`${config.apiBaseUrl}/repos`, {
        headers: { Authorization: `Bearer ${getAccessToken() ?? ""}` },
      });
      if (!response.ok) {
        throw new Error(`GET /repos -> HTTP ${response.status}`);
      }
      setRepos((await response.json()) as RepoSummary[]);
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  }

  function handleSignOut() {
    logout();
    setAuthed(false);
    setRepos(null);
  }

  return (
    <main className="app">
      <h1>Enterprise Git Platform</h1>
      {!authed ? (
        <button type="button" onClick={() => void login()}>
          Sign in
        </button>
      ) : (
        <>
          <p>Signed in via Keycloak (real Authorization Code + PKCE flow).</p>
          <button type="button" onClick={() => void loadRepos()} disabled={loading}>
            {loading ? "Loading…" : "Load repositories"}
          </button>
          <button type="button" onClick={handleSignOut}>
            Sign out
          </button>
          {repos && (
            <ul className="repo-list">
              {repos.map((repo) => (
                <li key={repo.id}>{repo.path}</li>
              ))}
            </ul>
          )}
        </>
      )}
      {error && (
        <p role="alert" className="error">
          {error}
        </p>
      )}
    </main>
  );
}

export default App;
