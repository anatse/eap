import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode } from "react";

/**
 * A conversation pinned to the right edge of the app (user feedback on the
 * AEP 2.0 build: "pin a dialog somewhere on the right so it is always
 * visible"). One conversation at a time stays open in a side panel while
 * the person moves through code, MRs and tasks, so asking the explorer
 * about the file on screen no longer means leaving that file. The pin is
 * remembered in localStorage: a reload or a new tab keeps it.
 */

export interface PinnedConversation {
  repoId: string;
  sessionId: string;
}

interface DockState {
  pinned: PinnedConversation | null;
  pin: (conversation: PinnedConversation) => void;
  unpin: () => void;
  isPinned: (repoId: string, sessionId: string) => boolean;
}

const STORAGE_KEY = "aep.pinnedConversation";

const DockContext = createContext<DockState | null>(null);

function readStored(): PinnedConversation | null {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (!raw) return null;
    const value = JSON.parse(raw) as Partial<PinnedConversation>;
    return typeof value.repoId === "string" && typeof value.sessionId === "string" ? { repoId: value.repoId, sessionId: value.sessionId } : null;
  } catch {
    return null;
  }
}

export function ConversationDockProvider({ children }: { children: ReactNode }) {
  const [pinned, setPinned] = useState<PinnedConversation | null>(readStored);

  useEffect(() => {
    try {
      if (pinned) window.localStorage.setItem(STORAGE_KEY, JSON.stringify(pinned));
      else window.localStorage.removeItem(STORAGE_KEY);
    } catch {
      // Storage is a convenience; a blocked one only means the pin is not remembered.
    }
  }, [pinned]);

  const pin = useCallback((conversation: PinnedConversation) => setPinned(conversation), []);
  const unpin = useCallback(() => setPinned(null), []);
  const isPinned = useCallback((repoId: string, sessionId: string) => pinned?.repoId === repoId && pinned.sessionId === sessionId, [pinned]);

  const value = useMemo(() => ({ pinned, pin, unpin, isPinned }), [pinned, pin, unpin, isPinned]);
  return <DockContext.Provider value={value}>{children}</DockContext.Provider>;
}

/** Outside the provider (tests rendering a page alone) pinning is simply unavailable. */
export function useConversationDock(): DockState | null {
  return useContext(DockContext);
}
