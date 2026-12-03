import { createContext, useContext } from "react";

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

export const DockContext = createContext<DockState | null>(null);

/** Outside the provider (tests rendering a page alone) pinning is simply unavailable. */
export function useConversationDock(): DockState | null {
  return useContext(DockContext);
}
