import { getOrg } from "@/api";
import { config } from "@/config";

/// The org-qualified repo address `resolve_org_qualified_path` (backend)
/// builds for real: `<org.path with dots replaced by slashes>/<repoPath>`
/// for an org-scoped repo, or just `repoPath` for an org-less one. Both
/// `EmptyRepoSetup` and `CloneUrls` need this identical resolution, so
/// it's shared rather than duplicated (the two used to compute it
/// separately, before UI-7 added the SSH form).
export async function resolveRepoAddress(repoPath: string, orgId?: string): Promise<string> {
  if (!orgId) return repoPath;
  try {
    const org = await getOrg(orgId);
    return `${org.path.replace(/\./g, "/")}/${repoPath}`;
  } catch {
    return repoPath;
  }
}

/// The two real clone URL forms for the same repo address -- HTTPS over
/// `config.apiBaseUrl` (the Smart HTTP transport every repo has always
/// supported) and SSH over `config.sshCloneHost` (P3-6's real transport,
/// UI-7's own new addition). The SSH username is free text, ignored
/// server-side (`ssh_server.rs`'s own doc) -- `git` here purely by the
/// same convention the PAT-over-HTTPS Basic-auth username already uses.
export function buildCloneUrls(address: string): { https: string; ssh: string } {
  return {
    https: `${config.apiBaseUrl}/${address}.git`,
    ssh: `ssh://git@${config.sshCloneHost}/${address}.git`,
  };
}
