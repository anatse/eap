import { useEffect, useRef, useState } from "react";
import { AlertCircle } from "lucide-react";
import { Route, Routes } from "react-router";
import { handleCallback, isAuthenticated, isCallback, login, logout } from "./auth";
import { AppShell } from "@/components/AppShell";
import { UserDirectoryProvider } from "@/components/UserDirectoryProvider";
import { RepoListPage } from "@/pages/RepoListPage";
import { RepoBrowsePage } from "@/pages/RepoBrowsePage";
import { CommitDiffPage } from "@/pages/CommitDiffPage";
import { CommitHistoryPage } from "@/pages/CommitHistoryPage";
import { StatsPage } from "@/pages/StatsPage";
import { OrgsPage } from "@/pages/OrgsPage";
import { OrgModelsRedirect } from "@/pages/OrgModelsRedirect";
import { OrgMcpConnectionsPage } from "@/pages/OrgMcpConnectionsPage";
import { OrgDetailPage } from "@/pages/OrgDetailPage";
import { MergeRequestListPage } from "@/pages/MergeRequestListPage";
import { MergeRequestDetailPage } from "@/pages/MergeRequestDetailPage";
import { SearchPage } from "@/pages/SearchPage";
import { ClusterPage } from "@/pages/ClusterPage";
import { RepoArchitecturePage } from "@/pages/RepoArchitecturePage";
import { RepoSpecPage } from "@/pages/RepoSpecPage";
import { RepoProductProcessesPage } from "@/pages/RepoProductProcessesPage";
import { RepoBranchesPage } from "@/pages/RepoBranchesPage";
import { RepoReleasesPage } from "@/pages/RepoReleasesPage";
import { RepoTasksPage } from "@/pages/RepoTasksPage";
import { ProposalWorkbenchPage } from "@/pages/ProposalWorkbenchPage";
import { RepoMirrorsPage } from "@/pages/RepoMirrorsPage";
import { RepoWebhooksPage } from "@/pages/RepoWebhooksPage";
import { RepoAccessPage } from "@/pages/RepoAccessPage";
import { RepoBranchProtectionPage } from "@/pages/RepoBranchProtectionPage";
import { RepoSettingsPage } from "@/pages/RepoSettingsPage";
import { SshKeysPage } from "@/pages/SshKeysPage";
import { AgentGrantsPage } from "@/pages/AgentGrantsPage";
import { McpSetupPage } from "@/pages/McpSetupPage";
import { AgentGuidePage } from "@/pages/AgentGuidePage";
import { ManualPage } from "@/pages/ManualPage";
import { AgentActivityPage } from "@/pages/AgentActivityPage";
import { RepoApprovalsPage } from "@/pages/RepoApprovalsPage";
import { RepoValidationsPage } from "@/pages/RepoValidationsPage";
import { RepoConversationsPage } from "@/pages/RepoConversationsPage";
import { RepoConversationPage } from "@/pages/RepoConversationPage";
import { RepoChangeViewPage } from "@/pages/RepoChangeViewPage";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";

function App() {
  const [authed, setAuthed] = useState(isAuthenticated());
  const [error, setError] = useState<string | null>(null);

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

  function handleSignOut() {
    logout();
    setAuthed(false);
  }

  if (!authed) {
    return (
      <main className="flex min-h-screen flex-col items-center justify-center gap-6 bg-background p-4">
        <div className="flex items-center gap-3">
          <span className="flex size-6 items-center justify-center rounded-md bg-primary" />
          <span className="font-mono text-lg font-semibold">AEP</span>
        </div>
        <Card className="w-full max-w-sm">
          <CardHeader className="items-center text-center">
            <CardTitle className="font-heading text-xl">Agentic Engineering Platform</CardTitle>
            <CardDescription>Sign in with your platform account to continue.</CardDescription>
          </CardHeader>
          <CardContent className="flex flex-col gap-3">
            <Button
              className="w-full"
              onClick={() => {
                // Real Docker Hub feedback: `void login()` here used to
                // discard a real rejection (e.g. no secure context for
                // `crypto.subtle`) as an unhandled promise rejection --
                // visible only in devtools, never to the person looking
                // at the button. Routed through the same sign-in-error
                // `Alert` below that `handleCallback`'s own failures
                // already use.
                setError(null);
                login().catch((e: unknown) => setError(String(e)));
              }}
            >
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
    <UserDirectoryProvider>
      <AppShell onSignOut={handleSignOut}>
        <Routes>
          <Route path="/" element={<RepoListPage />} />
          <Route path="/repos/:repoId/tree/*" element={<RepoBrowsePage mode="tree" />} />
          <Route path="/repos/:repoId/blob/*" element={<RepoBrowsePage mode="blob" />} />
          <Route path="/repos/:repoId/commits" element={<CommitHistoryPage />} />
          <Route path="/repos/:repoId/commits/:sha" element={<CommitDiffPage />} />
          <Route path="/repos/:repoId/merge-requests" element={<MergeRequestListPage />} />
          <Route path="/repos/:repoId/merge-requests/:mrId" element={<MergeRequestDetailPage />} />
          <Route path="/repos/:repoId/architecture" element={<RepoArchitecturePage />} />
          <Route path="/repos/:repoId/spec" element={<RepoSpecPage />} />
          <Route path="/repos/:repoId/product-processes" element={<RepoProductProcessesPage />} />
          <Route path="/repos/:repoId/mirrors" element={<RepoMirrorsPage />} />
          <Route path="/repos/:repoId/webhooks" element={<RepoWebhooksPage />} />
          <Route path="/repos/:repoId/access" element={<RepoAccessPage />} />
          <Route path="/repos/:repoId/branch-protection" element={<RepoBranchProtectionPage />} />
          <Route path="/repos/:repoId/settings" element={<RepoSettingsPage />} />
          <Route path="/repos/:repoId/branches" element={<RepoBranchesPage />} />
          <Route path="/repos/:repoId/releases" element={<RepoReleasesPage />} />
          <Route path="/repos/:repoId/tasks" element={<RepoTasksPage />} />
          <Route path="/repos/:repoId/conversations" element={<RepoConversationsPage />} />
          <Route path="/repos/:repoId/conversations/:sessionId" element={<RepoConversationPage />} />
          <Route path="/repos/:repoId/changes/:changeId/view" element={<RepoChangeViewPage />} />
          <Route path="/repos/:repoId/intents/new" element={<ProposalWorkbenchPage />} />
          <Route path="/repos/:repoId/agent-activity" element={<AgentActivityPage />} />
          <Route path="/repos/:repoId/approvals" element={<RepoApprovalsPage />} />
          <Route path="/repos/:repoId/validations" element={<RepoValidationsPage />} />
          <Route path="/stats" element={<StatsPage />} />
          <Route path="/orgs" element={<OrgsPage />} />
          <Route path="/orgs/:orgId" element={<OrgDetailPage />} />
          <Route path="/orgs/:orgId/models" element={<OrgModelsRedirect />} />
          <Route path="/orgs/:orgId/mcp-connections" element={<OrgMcpConnectionsPage />} />
          <Route path="/search" element={<SearchPage />} />
          <Route path="/cluster" element={<ClusterPage />} />
          <Route path="/ssh-keys" element={<SshKeysPage />} />
          <Route path="/agent-grants" element={<AgentGrantsPage />} />
          <Route path="/mcp-setup" element={<McpSetupPage />} />
          <Route path="/agents" element={<AgentGuidePage />} />
          <Route path="/docs" element={<ManualPage />} />
          <Route path="/docs/:slug" element={<ManualPage />} />
        </Routes>
      </AppShell>
    </UserDirectoryProvider>
  );
}

export default App;
