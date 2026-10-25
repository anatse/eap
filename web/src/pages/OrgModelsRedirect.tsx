import { Navigate, useLocation, useParams } from "react-router";

/// The Models page used to live at `/orgs/:id/models`; it is now the "Models and agents" tab of the organization's page.
/// Old links (and the `?view=` they carry) keep working.
export function OrgModelsRedirect() {
  const { orgId = "" } = useParams<{ orgId: string }>();
  const { search } = useLocation();
  const params = new URLSearchParams(search);
  params.set("tab", "models");
  return <Navigate to={`/orgs/${orgId}?${params.toString()}`} replace />;
}
