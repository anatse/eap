import { useTranslation } from "react-i18next";
import { Badge } from "@/components/ui/badge";

function variant(status: string): "default" | "secondary" | "destructive" | "outline" {
  if (status === "succeeded") return "default";
  if (status === "failed" || status === "timed_out") return "destructive";
  if (status === "cancelled" || status === "cancelling") return "outline";
  return "secondary";
}

/// The state of one validation execution, in words (durable-validation-runtime REQ-VAL-002).
export function ValidationStatusBadge({ status }: { status: string }) {
  const { t } = useTranslation();
  return <Badge variant={variant(status)}>{t(`repo_validations_page.status.${status}`, { defaultValue: status })}</Badge>;
}
