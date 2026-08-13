import { useEffect, useRef, useState } from "react";
import { AlertCircle, FolderGit2, GitBranch, LogOut, RefreshCw } from "lucide-react";
import { getAccessToken, handleCallback, isAuthenticated, isCallback, login, logout } from "./auth";
import { config } from "./config";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";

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
  //
  // `ranCallback` guards against a real bug found by hand, not a
  // theoretical one: React StrictMode (dev mode only) intentionally
  // double-invokes effects to surface impurity, and `handleCallback` is
  // genuinely not safe to run twice concurrently -- both invocations
  // start synchronously before either's first `await`, so the second
  // one reads `sessionStorage` keys the first has already cleared and
  // throws "invalid OAuth callback," even though the first invocation
  // goes on to succeed. The visible symptom was a real, reproducible
  // one: the authenticated view rendering correctly *alongside* a stale
  // error message that never cleared. A `useRef` (not `useState`, which
  // wouldn't be settled synchronously in time to block the second
  // invocation) makes the guard itself synchronous.
  const ranCallback = useRef(false);
  useEffect(() => {
    if (!isCallback() || ranCallback.current) return;
    ranCallback.current = true;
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

  // A signed-in view with no data yet is a worse first impression than
  // just fetching automatically -- the manual "Load repositories" button
  // from the first pass proved the round-trip; a real UI shouldn't make
  // the user ask for their own repo list by hand.
  useEffect(() => {
    if (authed && repos === null) void loadRepos();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [authed]);

  function handleSignOut() {
    logout();
    setAuthed(false);
    setRepos(null);
  }

  if (!authed) {
    return (
      <main className="flex min-h-screen items-center justify-center bg-muted/30 p-4">
        <Card className="w-full max-w-sm">
          <CardHeader className="items-center text-center">
            <div className="mb-2 flex size-12 items-center justify-center rounded-xl bg-primary text-primary-foreground">
              <GitBranch className="size-6" />
            </div>
            <CardTitle className="text-xl">Enterprise Git Platform</CardTitle>
            <CardDescription>Sign in with your platform account to continue.</CardDescription>
          </CardHeader>
          <CardContent className="flex flex-col gap-3">
            <Button className="w-full" onClick={() => void login()}>
              Sign in
            </Button>
            {error && (
              <Alert variant="destructive">
                <AlertCircle />
                <AlertTitle>Sign-in failed</AlertTitle>
                <AlertDescription>{error}</AlertDescription>
              </Alert>
            )}
          </CardContent>
        </Card>
      </main>
    );
  }

  return (
    <main className="min-h-screen bg-muted/30">
      <header className="flex items-center justify-between border-b bg-background px-6 py-3">
        <div className="flex items-center gap-2 font-heading font-medium">
          <GitBranch className="size-5" />
          Enterprise Git Platform
        </div>
        <Button variant="ghost" size="sm" onClick={handleSignOut}>
          <LogOut />
          Sign out
        </Button>
      </header>

      <div className="mx-auto max-w-2xl px-4 py-8">
        <div className="mb-4 flex items-center justify-between">
          <h1 className="font-heading text-lg font-medium">Repositories</h1>
          <Button variant="outline" size="sm" onClick={() => void loadRepos()} disabled={loading}>
            <RefreshCw className={loading ? "animate-spin" : ""} />
            Refresh
          </Button>
        </div>

        {error && (
          <Alert variant="destructive" className="mb-4">
            <AlertCircle />
            <AlertTitle>Something went wrong</AlertTitle>
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}

        {loading && !repos && (
          <div className="flex flex-col gap-2">
            {[...Array(5)].map((_, i) => (
              <Skeleton key={i} className="h-14 w-full rounded-lg" />
            ))}
          </div>
        )}

        {repos && (
          <Card className="p-0">
            <ul className="divide-y">
              {repos.map((repo) => (
                <li key={repo.id} className="flex items-center gap-3 px-4 py-3 hover:bg-muted/50">
                  <FolderGit2 className="size-4 shrink-0 text-muted-foreground" />
                  <span className="truncate font-mono text-sm">{repo.path}</span>
                </li>
              ))}
              {repos.length === 0 && (
                <li className="px-4 py-6 text-center text-sm text-muted-foreground">No repositories yet.</li>
              )}
            </ul>
          </Card>
        )}
      </div>
    </main>
  );
}

export default App;
