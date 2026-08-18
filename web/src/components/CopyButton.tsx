import { useState } from "react";
import { Check, Copy } from "lucide-react";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";

/// A small copy-to-clipboard icon button, showing a real "copied"
/// checkmark for a moment rather than a toast -- first written for
/// `CloneUrls`' own HTTPS/SSH URL fields, now shared with the blob
/// view's file-stats bar (UI-9 GitVerse-parity follow-up).
export function CopyButton({ text, className }: { text: string; className?: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <Button
      variant="ghost"
      size="sm"
      className={cn("h-6 w-6 p-0", className)}
      onClick={() => {
        void navigator.clipboard.writeText(text);
        setCopied(true);
        setTimeout(() => setCopied(false), 1500);
      }}
    >
      {copied ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
    </Button>
  );
}
