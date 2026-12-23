import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { AlertCircle, ArrowUp, Bot, FileCode, Maximize2, MessageSquare, Pencil, Pin, PinOff, ShieldCheck, Trash2, Wrench, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useNavigate, useParams } from "react-router";
import {
  type ConversationActionKind,
  type ConversationEventInfo,
  type AgentTaskInfo,
  type ConversationSessionInfo,
  type ProposalRevisionTarget,
  ConversationStreamFatalError,
  type QuestionInfo,
  askExplorer,
  requestProposal,
  createConversationProposal,
  getConversationSession,
  getTask,
  getMergeRequest,
  getCurrentUser,
  appendConversationMessage,
  createConversationSession,
  listConversationEvents,
  getConversationVersionContent,
  publishConversationVersion,
  deleteConversationSession,
  listQuestions,
  renameConversationSession,
  streamConversationEvents,
  submitConversationAction,
} from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Markdown } from "@/components/Markdown";
import { useConversationDock } from "@/components/ConversationDock";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import { useRepoDisplayName } from "@/lib/useRepoDisplayName";
import { resolveDisplayName, useUserDirectory } from "@/lib/userDirectory";

/// Insert-or-ignore by sequence: the stream, a just-sent message's own
/// response and a reconnect's replay can all deliver the same event, and
/// the log must show it exactly once, in order.
function mergeEvent(prev: ConversationEventInfo[], event: ConversationEventInfo): ConversationEventInfo[] {
  if (prev.some((e) => e.sequence === event.sequence)) return prev;
  return [...prev, event].sort((a, b) => a.sequence - b.sequence);
}


/// What the request's task status means to a person. A request nobody has taken for a while says so,
/// and where the usual reasons are, instead of showing nothing.
function requestStatusText(t: (key: string, options?: Record<string, unknown>) => string, status: AgentTaskInfo["status"] | "unknown", sinceMs: number): string {
  const seconds = Math.round(sinceMs / 1000);
  if (status === "in_progress") return t("repo_conversation_page.agent_proposal.status_working");
  if (status === "done") return t("repo_conversation_page.agent_proposal.status_done");
  if (status === "cancelled") return t("repo_conversation_page.agent_proposal.status_cancelled");
  if (status === "unknown") return t("repo_conversation_page.agent_proposal.status_unknown");
  return seconds < 45 ? t("repo_conversation_page.agent_proposal.status_queued") : t("repo_conversation_page.agent_proposal.status_waiting", { seconds });
}

function shortSha(sha: string): string {
  return sha.length > 8 ? sha.slice(0, 8) : sha;
}

export function RepoConversationPage() {
  const { repoId = "", sessionId = "" } = useParams<{ repoId: string; sessionId: string }>();
  return <ConversationView key={`${repoId}:${sessionId}`} repoId={repoId} sessionId={sessionId} variant="page" />;
}

/// Ready-made first questions for an empty exploration: a blank box with
/// "start a dialogue" left a person guessing what the explorer can answer.
const EXPLORE_SUGGESTIONS = ["suggest_overview", "suggest_modules", "suggest_entry"] as const;

/// `mvp-ai-programming-path` tasks 3.1/3.2: the ordered protocol events
/// (message/tool/provenance/request), read live off the durable store over
/// SSE. The stream reconnects on its own with `Last-Event-ID`, so a dropped
/// connection restores history instead of losing or duplicating it; the
/// durability itself lives in Postgres, not in this connection.
///
/// One view, two places: the conversation's own page, and the dock on the
/// right edge of the app where a pinned conversation stays open while the
/// person works elsewhere (`ConversationDock`). The dock variant drops the
/// breadcrumb and fits the narrow column; everything it can do is the same.
export function ConversationView({ repoId, sessionId, variant }: { repoId: string; sessionId: string; variant: "page" | "dock" }) {
  const { t, i18n } = useTranslation();
  const navigate = useNavigate();
  const dock = useConversationDock();
  const pinned = dock?.isPinned(repoId, sessionId) ?? false;
  const inDock = variant === "dock";
  const repoName = useRepoDisplayName(repoId);
  const usersBySub = useUserDirectory();
  const [mySubject, setMySubject] = useState<string | null>(null);
  const [session, setSession] = useState<ConversationSessionInfo | null>(null);

  const [events, setEvents] = useState<ConversationEventInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [reconnecting, setReconnecting] = useState(false);
  const [draft, setDraft] = useState("");
  const [sending, setSending] = useState(false);
  // What is happening to each question asked of an explorer, from the platform.
  const [questions, setQuestions] = useState<QuestionInfo[]>([]);
  const [proposalPending, setProposalPending] = useState(false);
  // Renaming: the name is edited in place; Enter saves, Escape cancels.
  const [editingTitle, setEditingTitle] = useState(false);
  const [titleDraft, setTitleDraft] = useState("");
  const [agentProposal, setAgentProposal] = useState<{ pending: boolean; taskId: string | null }>({ pending: false, taskId: null });
  const [revisionMode, setRevisionMode] = useState(false);
  const [proposalTargetStatus, setProposalTargetStatus] = useState<string | null>(null);
  // What is happening to the request an agent was asked to write a proposal for: the task's own status,
  // read while it is not finished, and how long it has waited. "Request sent" alone left a person guessing
  // whether it had reached anyone.
  const [requestStatus, setRequestStatus] = useState<{ status: AgentTaskInfo["status"] | "unknown"; sinceMs: number } | null>(null);
  const logRef = useRef<HTMLDivElement>(null);
  // State updates render asynchronously, so this ref closes the same-tick double-submit window.
  const conversationSubmitInFlight = useRef(false);

  useEffect(() => {
    setEvents(null);
    setError(null);
    const controller = new AbortController();
    void streamConversationEvents(
      repoId,
      sessionId,
      0,
      (event) => setEvents((prev) => mergeEvent(prev ?? [], event)),
      controller.signal,
      (state) => {
        setReconnecting(state === "reconnecting");
        if (state === "connected") setEvents((prev) => prev ?? []);
      },
    ).catch((e) => {
      if (e instanceof ConversationStreamFatalError) setError(String(e.message));
    });
    return () => controller.abort();
  }, [repoId, sessionId]);

  // Scrolls the log itself, never the window: `scrollIntoView` also moved
  // whatever page sat behind the docked conversation.
  useEffect(() => {
    const log = logRef.current;
    if (log) log.scrollTo({ top: log.scrollHeight, behavior: "smooth" });
  }, [events]);

  const refreshQuestions = useCallback(async () => {
    try {
      setQuestions(await listQuestions(repoId, sessionId));
    } catch {
      // A status is a hint for the person; failing to read one must not break the page.
    }
  }, [repoId, sessionId]);

  useEffect(() => {
    setQuestions([]);
    void refreshQuestions();
  }, [refreshQuestions]);

  // Poll while something is still unanswered, and only then: an answered or
  // failed question needs no further asking of the platform.
  const waitingForAnswer = questions.some((q) => q.status === "queued" || q.status === "answering" || q.status === "stuck");
  useEffect(() => {
    if (!waitingForAnswer) return;
    const timer = setInterval(() => void refreshQuestions(), QUESTION_POLL_MS);
    return () => clearInterval(timer);
  }, [waitingForAnswer, refreshQuestions]);

  useEffect(() => {
    getCurrentUser()
      .then((user) => setMySubject(user.subject))
      .catch(() => setMySubject(null));
  }, []);

  useEffect(() => {
    setSession(null);
    getConversationSession(repoId, sessionId)
      .then(setSession)
      .catch(() => setSession(null));
  }, [repoId, sessionId]);

  // An agent's proposal puts a new version on the session; the approval buttons belong to that
  // version, so the session is read again when the proposal's event arrives.
  useEffect(() => {
    const proposed = (events ?? []).filter((e) => e.kind === "provenance" && ["proposal_created", "proposal_updated"].includes((e.payload as { action?: string }).action ?? "")).pop();
    const intentSha = (proposed?.payload as { intent_sha?: string } | undefined)?.intent_sha;
    if (!intentSha || session?.intent_sha === intentSha) return;
    getConversationSession(repoId, sessionId).then(setSession).catch(() => undefined);
  }, [events, session?.intent_sha, repoId, sessionId]);

  // Asking again is a new question with its own id: the old one stays as it was.
  async function askAgain(question: string) {
    setError(null);
    try {
      const { event } = await askExplorer(repoId, sessionId, crypto.randomUUID(), question);
      setEvents((prev) => mergeEvent(prev ?? [], event));
      void refreshQuestions();
    } catch (e) {
      setError(String(e));
    }
  }

  // Sending is asking: the message is an ordinary conversation message and one
  // explorer task is queued for it; the trace, sources and answer arrive here as
  // agent events on the same stream. (A plain message nobody answers was a
  // second button that went nowhere, so there is no such button.)
  async function ask() {
    const question = draft.trim();
    if (!question || conversationSubmitInFlight.current) return;
    conversationSubmitInFlight.current = true;
    setSending(true);
    setError(null);
    try {
      if (session?.mode === "intent") {
        // An intent conversation is a dialogue: what is written is a message, and no explorer is asked.
        const event = await appendConversationMessage(repoId, sessionId, crypto.randomUUID(), question);
        setEvents((prev) => mergeEvent(prev ?? [], event));
        setDraft("");
      } else {
        const { event } = await askExplorer(repoId, sessionId, crypto.randomUUID(), question);
        setEvents((prev) => mergeEvent(prev ?? [], event));
        setDraft("");
        void refreshQuestions();
      }
    } catch (e) {
      setError(String(e));
    } finally {
      conversationSubmitInFlight.current = false;
      setSending(false);
    }
  }

  const canAct = !!session && !!session.intent_sha && !!session.spec_sha && mySubject !== null && session.subject === mySubject;

  async function createProposal() {
    if (!session?.title || !canAct) return;
    setProposalPending(true);
    setError(null);
    try {
      const slug = session.title.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "").slice(0, 48) || "conversation-proposal";
      const result = await createConversationProposal(repoId, sessionId, crypto.randomUUID(), slug, session.title);
      setEvents((prev) => mergeEvent(prev ?? [], result.event));
    } catch (e) {
      setError(String(e));
    } finally {
      setProposalPending(false);
    }
  }

  const isOwner = !!session && mySubject !== null && session.subject === mySubject;
  const isIntent = session?.mode === "intent";

  async function deleteThis() {
    if (!window.confirm(t("repo_conversations_page.delete_hint"))) return;
    try {
      await deleteConversationSession(repoId, sessionId);
      if (pinned) dock?.unpin();
      if (!inDock) navigate(`/repos/${repoId}/conversations`, { state: { repoPath: repoName } });
    } catch (e) {
      // The platform says why it refused (an agent is still working, a version was approved).
      setError(String(e));
    }
  }

  async function saveTitle() {
    if (!session) return;
    setEditingTitle(false);
    if (titleDraft.trim() === (session.title ?? "")) return;
    try {
      setSession(await renameConversationSession(repoId, sessionId, titleDraft));
    } catch (e) {
      setError(String(e));
    }
  }

  useEffect(() => {
    const taskId = agentProposal.taskId;
    if (!taskId) {
      setRequestStatus(null);
      return;
    }
    const started = Date.now();
    let stopped = false;
    const poll = async () => {
      let status: AgentTaskInfo["status"] | "unknown" = "unknown";
      try {
        status = (await getTask(repoId, taskId)).status;
      } catch {
        // The status is a courtesy: a failed read shows "unknown", it never blocks anything.
      }
      if (stopped) return;
      setRequestStatus({ status, sinceMs: Date.now() - started });
      if (status === "done" || status === "cancelled" || status === "blocked") return;
      timer = window.setTimeout(() => void poll(), 4000);
    };
    let timer = window.setTimeout(() => void poll(), 0);
    return () => {
      stopped = true;
      window.clearTimeout(timer);
    };
  }, [agentProposal.taskId, repoId]);

  // The agent is still on an earlier request: a message written now is added to the dialogue and read at the
  // next request, not asked for again (two runs over one conversation would only race).
  const agentBusy = agentProposal.taskId !== null && !(requestStatus && (requestStatus.status === "done" || requestStatus.status === "cancelled" || requestStatus.status === "blocked"));
  const [notice, setNotice] = useState<string | null>(null);
  const latestProposal = [...(events ?? [])].reverse().find((event) => {
    const payload = event.payload as { action?: string; merge_request_id?: string; commit?: string };
    return event.kind === "provenance" && (payload.action === "proposal_created" || payload.action === "proposal_updated") && typeof payload.merge_request_id === "string" && typeof payload.commit === "string";
  });
  const latestProposalPayload = latestProposal?.payload as { merge_request_id?: string; commit?: string } | undefined;
  useEffect(() => {
    let current = true;
    setProposalTargetStatus(null);
    if (latestProposalPayload?.merge_request_id) {
      void getMergeRequest(repoId, latestProposalPayload.merge_request_id)
        .then((mergeRequest) => { if (current) setProposalTargetStatus(mergeRequest.status); })
        .catch(() => { if (current) setProposalTargetStatus(null); });
    }
    return () => { current = false; };
  }, [latestProposalPayload?.merge_request_id, repoId]);
  const revisionTarget: ProposalRevisionTarget | undefined = revisionMode && latestProposalPayload?.merge_request_id && latestProposalPayload.commit
    ? { merge_request_id: latestProposalPayload.merge_request_id, expected_base_sha: latestProposalPayload.commit, request_mode: proposalTargetStatus === "merged" ? "amendment" : "revision" }
    : undefined;

  // In an intent conversation an answer is a turn of the dialogue with the agent: what is typed goes into the
  // conversation and the agent is asked in the same action. One request per action; the ids make a repeated
  // delivery of the same click harmless.
  async function askAgentForProposal(target?: ProposalRevisionTarget) {
    if (!session || mySubject === null || session.subject !== mySubject || conversationSubmitInFlight.current) return;
    conversationSubmitInFlight.current = true;
    setAgentProposal((current) => ({ ...current, pending: true }));
    setError(null);
    setNotice(null);
    try {
      const typed = draft.trim();
      if (typed) {
        const event = await appendConversationMessage(repoId, sessionId, crypto.randomUUID(), typed);
        setEvents((prev) => mergeEvent(prev ?? [], event));
        setDraft("");
      }
      if (agentBusy) {
        if (typed) setNotice(t("repo_conversation_page.agent_proposal.busy_notice"));
        setAgentProposal((current) => ({ ...current, pending: false }));
        return;
      }
      const result = await requestProposal(repoId, sessionId, crypto.randomUUID(), typed || t("repo_conversation_page.agent_proposal.instruction"), target);
      setAgentProposal({ pending: false, taskId: result.task_id });
    } catch (e) {
      setAgentProposal((current) => ({ ...current, pending: false }));
      setError(String(e));
    } finally {
      conversationSubmitInFlight.current = false;
    }
  }

  // The box's own action: to the agent in an intent conversation, to the explorer in an exploration.
  const submitDraft = () => (isIntent ? askAgentForProposal() : ask());

  return (
    <div className={inDock ? "flex h-full min-h-0 flex-col px-3 py-3" : "mx-auto flex h-[calc(100vh-3.25rem)] max-w-6xl flex-col px-4 py-6"}>
      {!inDock && <div className="mb-4 flex items-center justify-between gap-2">
        <Breadcrumb className="min-w-0">
          <BreadcrumbList>
            <BreadcrumbItem>
              <BreadcrumbLink asChild>
                <Link to="/">{t("common.repositories")}</Link>
              </BreadcrumbLink>
            </BreadcrumbItem>
            <BreadcrumbSeparator />
            <BreadcrumbItem>
              <BreadcrumbLink asChild>
                <Link to={`/repos/${repoId}/tree`} state={{ repoPath: repoName }} className="font-mono truncate max-w-[8rem] sm:max-w-[16rem] inline-block align-bottom">
                  {repoName}
                </Link>
              </BreadcrumbLink>
            </BreadcrumbItem>
            <BreadcrumbSeparator />
            <BreadcrumbItem>
              <BreadcrumbLink asChild>
                <Link to={`/repos/${repoId}/conversations`} state={{ repoPath: repoName }}>
                  {t("repo_nav.conversations")}
                </Link>
              </BreadcrumbLink>
            </BreadcrumbItem>
            <BreadcrumbSeparator />
            <BreadcrumbPage className="font-mono text-xs">{sessionId.slice(0, 8)}</BreadcrumbPage>
          </BreadcrumbList>
        </Breadcrumb>
        {reconnecting && (
          <Badge variant="outline" className="shrink-0 text-amber-700 dark:text-amber-500" role="status">
            {t("repo_conversation_page.reconnecting")}
          </Badge>
        )}
      </div>}

      {inDock && (
        <div className="mb-1 flex items-center gap-1.5 text-[11px] text-muted-foreground">
          <MessageSquare className="size-3.5 shrink-0" />
          <Link to={`/repos/${repoId}/conversations`} state={{ repoPath: repoName }} className="truncate font-mono hover:text-foreground">
            {repoName}
          </Link>
          {reconnecting && <span className="text-amber-700 dark:text-amber-500" role="status">· {t("repo_conversation_page.reconnecting")}</span>}
          <span className="ml-auto flex shrink-0 items-center">
            <Button variant="ghost" size="icon" className="size-7" asChild title={t("repo_conversation_page.dock.open_full")}>
              <Link to={`/repos/${repoId}/conversations/${sessionId}`} state={{ repoPath: repoName }} aria-label={t("repo_conversation_page.dock.open_full")}>
                <Maximize2 className="size-3.5" />
              </Link>
            </Button>
            <Button variant="ghost" size="icon" className="size-7" onClick={() => dock?.unpin()} aria-label={t("repo_conversation_page.dock.close")} title={t("repo_conversation_page.dock.close")}>
              <X className="size-4" />
            </Button>
          </span>
        </div>
      )}

      {session && (
        <div className={`flex items-center gap-2 ${inDock ? "mb-2" : "mb-3"}`} data-testid="conversation-heading">
          {editingTitle ? (
            <Input
              autoFocus
              value={titleDraft}
              maxLength={120}
              className="h-8 max-w-md"
              onChange={(e) => setTitleDraft(e.target.value)}
              onBlur={() => void saveTitle()}
              onKeyDown={(e) => {
                if (e.key === "Enter") void saveTitle();
                if (e.key === "Escape") setEditingTitle(false);
              }}
              aria-label={t("repo_conversation_page.rename")}
            />
          ) : (
            <h1 className={`truncate font-semibold ${inDock ? "text-sm" : "text-lg"}`}>{session.title || t("repo_conversations_page.untitled")}</h1>
          )}
          <Badge variant="outline" className="shrink-0" title={t(`repo_conversations_page.mode_${session.mode}_hint`)}>{t(`repo_conversations_page.mode_${session.mode}`)}</Badge>
          {isOwner && !editingTitle && (
            <Button variant="ghost" size="icon" className="size-7 shrink-0" aria-label={t("repo_conversation_page.rename")} title={t("repo_conversation_page.rename")} onClick={() => { setTitleDraft(session.title ?? ""); setEditingTitle(true); }}>
              <Pencil className="size-3.5" />
            </Button>
          )}
          {dock && !inDock && !editingTitle && (
            <Button
              variant={pinned ? "secondary" : "ghost"}
              size="sm"
              className="ml-auto h-7 shrink-0 gap-1.5 text-xs text-muted-foreground"
              onClick={() => (pinned ? dock.unpin() : dock.pin({ repoId, sessionId }))}
              title={t(pinned ? "repo_conversation_page.dock.unpin_hint" : "repo_conversation_page.dock.pin_hint")}
              data-testid="pin-conversation"
            >
              {pinned ? <PinOff className="size-3.5" /> : <Pin className="size-3.5" />}
              {t(pinned ? "repo_conversation_page.dock.unpin" : "repo_conversation_page.dock.pin")}
            </Button>
          )}
          {isOwner && !editingTitle && (
            <Button variant="ghost" size="icon" className={`${dock && !inDock ? "" : "ml-auto "}size-7 shrink-0 text-muted-foreground`} aria-label={t("repo_conversations_page.delete")} title={t("repo_conversations_page.delete")} onClick={() => void deleteThis()} data-testid="delete-conversation">
              <Trash2 className="size-3.5" />
            </Button>
          )}
        </div>
      )}

      {session && isOwner && (
        <IntentFormationSection
          repoId={repoId}
          session={session}
          events={events}
          onPublished={() => {
            // The real server events come back -- no synthetic stand-in.
            listConversationEvents(repoId, sessionId).then(setEvents).catch(() => undefined);
            getConversationSession(repoId, sessionId).then(setSession).catch(() => undefined);
          }}
        />
      )}

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      <div ref={logRef} className="min-h-0 flex-1 overflow-y-auto rounded-lg border">
        {events === null && <div className="p-4 text-sm text-muted-foreground">{t("repo_conversation_page.loading")}</div>}
        {events && events.length === 0 && (
          <div className="flex flex-col gap-3 p-4 text-sm text-muted-foreground">
            <p>{isIntent ? t("repo_conversation_page.empty_intent") : t("repo_conversation_page.empty")}</p>
            {!isIntent && session && (
              <div className="flex flex-col items-start gap-1.5">
                {EXPLORE_SUGGESTIONS.map((key) => (
                  <button
                    key={key}
                    type="button"
                    className="rounded-full border px-3 py-1 text-left text-xs text-foreground transition-colors hover:bg-accent"
                    onClick={() => setDraft(t(`repo_conversation_page.${key}`))}
                  >
                    {t(`repo_conversation_page.${key}`)}
                  </button>
                ))}
              </div>
            )}
          </div>
        )}
        {events && events.length > 0 && (
          <ul className="flex flex-col gap-1 p-3">
            {groupToolCalls(events).map((block) => {
              const row = (event: ConversationEventInfo) => (
                <ConversationEventRow
                  key={event.id}
                  repoId={repoId}
                  event={event}
                  isMine={event.actor_subject === mySubject}
                  actorName={resolveDisplayName(usersBySub, event.actor_subject)}
                  locale={i18n.language}
                  question={questions.find((q) => q.client_event_id === event.client_event_id)}
                  onAskAgain={(text) => void askAgain(text)}
                />
              );
              return Array.isArray(block) ? <ToolCallGroup key={block[0].id} calls={block} renderRow={row} /> : row(block);
            })}
          </ul>
        )}
      </div>

      {isIntent && session?.intent_sha && session.spec_sha && (
        <ActionBar
          repoId={repoId}
          session={session}
          enabled={canAct}
          approvedAt={
            // REQ-AAP-009: the durable approval of the current pair, not an event-scanning
            // heuristic -- an approval an agent recorded for itself used to hide the button from
            // the person it belongs to. Only a human approval counts.
            session.version_approval && session.version_approval.approved_kind === "human"
              ? session.version_approval.created_at
              : null
          }
          onSubmitted={(event) => {
            setEvents((prev) => mergeEvent(prev ?? [], event));
            // An approval changes what the session itself says (version_approval), not only the
            // event list: re-read it so the button's own state follows the durable answer.
            if ((event.payload as { action?: string } | undefined)?.action === "approval") {
              getConversationSession(repoId, sessionId).then(setSession).catch(() => undefined);
            }
          }}
        />
      )}
      {isIntent && session?.intent_sha && session.spec_sha && (
        <div className="mt-2 flex justify-end">
          <Button variant="secondary" size="sm" disabled={!canAct || proposalPending} onClick={() => void createProposal()}>
            {proposalPending ? "Создание draft MR…" : "Создать OpenSpec draft MR"}
          </Button>
        </div>
      )}

      {/* The agent writes the intent and the spec itself, so a plain conversation is enough: the only
          condition is that it is the caller's own. */}
      {isIntent && isOwner && (
        <div className="mt-2 flex items-center justify-end gap-2">
          {latestProposalPayload?.merge_request_id && latestProposalPayload.commit && (
            <label className="mr-auto flex items-center gap-2 text-xs text-muted-foreground" data-testid="proposal-revision-target">
              <input type="checkbox" checked={revisionMode} disabled={agentProposal.pending || agentBusy} onChange={(event) => setRevisionMode(event.target.checked)} />
              {t(proposalTargetStatus === "merged" ? "repo_conversation_page.agent_proposal.amend_target" : "repo_conversation_page.agent_proposal.revise_target", { mr: latestProposalPayload.merge_request_id.slice(0, 8), sha: shortSha(latestProposalPayload.commit) })}
            </label>
          )}
          {agentProposal.taskId && (
            <span className="text-xs text-muted-foreground" role="status" data-testid="agent-proposal-requested">
              {t("repo_conversation_page.agent_proposal.requested", { task: agentProposal.taskId.slice(0, 8) })}
              {requestStatus && ` · ${requestStatusText(t, requestStatus.status, requestStatus.sinceMs)}`}
            </span>
          )}
          {notice && <span className="text-xs text-amber-700 dark:text-amber-500" role="status">{notice}</span>}
          <Button variant="secondary" size="sm" disabled={agentProposal.pending || agentBusy} onClick={() => void askAgentForProposal(revisionTarget)} title={t("repo_conversation_page.agent_proposal.hint")}>
            {agentProposal.pending ? t("repo_conversation_page.agent_proposal.asking") : revisionTarget ? t("repo_conversation_page.agent_proposal.revise") : t("repo_conversation_page.agent_proposal.ask")}
          </Button>
        </div>
      )}

      <div className="mt-3 flex items-end gap-2">
        <Textarea
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey) {
              e.preventDefault();
              if (!sending && !agentProposal.pending && draft.trim()) void submitDraft();
            }
          }}
          placeholder={isIntent ? t("repo_conversation_page.message_placeholder_intent") : t("repo_conversation_page.message_placeholder")}
          className="min-h-11 flex-1 resize-none"
          disabled={sending || agentProposal.pending}
        />
        <Button size="icon" disabled={sending || agentProposal.pending || !draft.trim()} onClick={() => void submitDraft()} aria-label={t("repo_conversation_page.send")} title={isIntent ? t("repo_conversation_page.send_hint_intent") : t("repo_conversation_page.send_hint")}>
          <ArrowUp className="size-4" />
        </Button>
      </div>
    </div>
  );
}

/// Typed clarification/approval/risk/acceptance actions for the exact
/// version this session names. The buttons only *offer* the action: the
/// gate is the server's (exact `intent_sha`/`spec_sha`, session owner), so
/// hiding or disabling a button here is a courtesy, never the control --
/// task 3.2's own named ловушка is treating it as one. A plain «одобряю»
/// typed in the box above stays an ordinary message.
/// ITD-R01 (intent-to-delivery-short-path): the owner forms the intent from
/// the Conversation UI itself. From an exploration the action starts a
/// LINKED intent session — the exploration keeps its immutable mode, the
/// provenance link is how the research context reaches the proposal, and a
/// direct start with an intent session works the same from here on. In an
/// intent session that has no version pair yet, the owner drafts the intent
/// and the spec and publishes them: the server computes the real content
/// hashes (no client SHA anywhere, no preliminary git commit) and stores the
/// exact texts in the durable provenance event, so a page reload restores
/// the draft byte-for-byte. Nothing here approves: the person approves the
/// exact published pair through the usual conversation action, and only
/// then does the existing proposal-request gate open.
function IntentFormationSection({ repoId, session, events, onPublished }: { repoId: string; session: ConversationSessionInfo; events: ConversationEventInfo[] | null; onPublished: () => void }) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const [intentText, setIntentText] = useState("");
  const [restored, setRestored] = useState(false);
  const [pending, setPending] = useState(false);
  const [localError, setLocalError] = useState<string | null>(null);
  const [editing, setEditing] = useState(false);
  const isIntent = session.mode === "intent";
  const hasPair = !!session.intent_sha && !!session.spec_sha;

  // A reload must give the owner their exact published content back. The
  // authoritative source is the server (it sees the whole event history --
  // the publication may live far beyond the first events page), keyed by the
  // CURRENT pair: locally kept text is never presented as the current
  // version's content, and an agent-prepared version is a different version.
  const [publishedContent, setPublishedContent] = useState<{ intent_text: string; specs: { capability: string; content: string }[] } | null>(null);
  // While the pair is switching, the PREVIOUS pair's content is not shown:
  // the view states it is loading instead of posing an old version as the
  // current one. The editable text is kept across event arrivals -- only the
  // server's authoritative content for a NEW pair replaces it.
  const [publishedLoading, setPublishedLoading] = useState(false);
  const approvedNow = hasPair && session.version_approval?.approved_kind === "human";
  useEffect(() => {
    if (!isIntent || !hasPair) { setPublishedContent(null); setPublishedLoading(false); return; }
    let stale = false;
    setPublishedLoading(true);
    getConversationVersionContent(repoId, session.id, session.intent_sha!, session.spec_sha!)
      .then((content) => {
        if (stale) return;
        setPublishedContent(content);
        // A genuinely new pair (not the same content re-read) becomes the
        // draft; the editable text typed for the previous pair is not kept.
        setIntentText(content?.intent_text ?? "");
        setRestored(true);
        setPublishedLoading(false);
      })
      .catch(() => { if (!stale) { setPublishedContent(null); setPublishedLoading(false); } });
    return () => { stale = true; };
  }, [repoId, isIntent, hasPair, session.intent_sha, session.spec_sha, session.id]);

  // The carried discussion seeds the draft ONCE, before any publication --
  // event arrivals never overwrite what the owner is typing.
  useEffect(() => {
    if (restored || !isIntent || !events || publishedContent) return;
    const linked = [...events].reverse().find((e) => e.kind === "message" && (e.payload as { linked_context?: boolean }).linked_context);
    const carried = (linked?.payload as { text?: string } | undefined)?.text;
    if (carried) { setIntentText(carried); setRestored(true); }
  }, [events, isIntent, restored, publishedContent]);

  async function startLinkedIntent() {
    setPending(true);
    setLocalError(null);
    try {
      const created = await createConversationSession(repoId, { mode: "intent", title: session.title ?? undefined, linked_source_session_id: session.id });
      navigate(`/repos/${repoId}/conversations/${created.id}`);
    } catch (e) {
      setLocalError(String(e));
      setPending(false);
    }
  }

  // The intent is all the owner writes: the server computes the real content
  // hashes and the propose agent prepares the technical specification from
  // the approved intent plus the carried research context.
  async function publish() {
    if (!intentText.trim()) return;
    setPending(true);
    setLocalError(null);
    try {
      await publishConversationVersion(repoId, session.id, crypto.randomUUID(), intentText, []);
      setEditing(false);
      onPublished();
    } catch (e) {
      setLocalError(String(e));
    } finally {
      setPending(false);
    }
  }

  if (!isIntent) {
    return (
      <div className="mb-3 flex items-center gap-2" data-testid="form-intent-explore">
        <Button size="sm" className="h-8 gap-1.5" disabled={pending} onClick={() => void startLinkedIntent()} title={t("repo_conversation_page.form_intent.linked_hint")}>
          <FileCode className="size-3.5" />
          {t("repo_conversation_page.form_intent.action")}
        </Button>
        <span className="text-xs text-muted-foreground">{t("repo_conversation_page.form_intent.linked_hint")}</span>
      </div>
    );
  }
  if (hasPair && !editing) {
    // Published content stays visible after a reload, approved or not.
    return (
      <div className="mb-3 flex flex-col gap-1 rounded-lg border p-3" data-testid="form-intent-published">
        <p className="text-xs text-muted-foreground">
          {publishedLoading ? t("repo_conversation_page.form_intent.loading") : approvedNow ? t("repo_conversation_page.form_intent.approved") : t("repo_conversation_page.form_intent.awaiting")}
        </p>
        {!publishedLoading && <p className="whitespace-pre-wrap text-sm" data-testid="form-intent-published-text">{publishedContent?.intent_text ?? ""}</p>}
        <div>
          <Button variant="outline" size="sm" className="h-7 gap-1.5 text-xs" onClick={() => setEditing(true)} data-testid="form-intent-revise">
            {t("repo_conversation_page.form_intent.revise")}
          </Button>
          <span className="ml-2 text-xs text-muted-foreground">{t("repo_conversation_page.form_intent.revise_hint")}</span>
        </div>
      </div>
    );
  }
  return (
    <div className="mb-3 flex flex-col gap-2 rounded-lg border p-3" data-testid="form-intent-draft">
      <p className="text-xs text-muted-foreground">{publishedContent ? t("repo_conversation_page.form_intent.restored") : t("repo_conversation_page.form_intent.hint")}</p>
      {hasPair && <p className="text-xs text-amber-700 dark:text-amber-500">{t("repo_conversation_page.form_intent.invalidates")}</p>}
      <Textarea value={intentText} onChange={(e) => setIntentText(e.target.value)} placeholder={t("repo_conversation_page.form_intent.intent_placeholder")} rows={3} aria-label={t("repo_conversation_page.form_intent.intent_label")} data-testid="form-intent-text" />
      {localError && <p className="text-xs text-destructive">{localError}</p>}
      <div>
        <Button size="sm" className="h-8 gap-1.5" disabled={pending || !intentText.trim()} onClick={() => void publish()} data-testid="form-intent-publish">
          {t("repo_conversation_page.form_intent.publish")}
        </Button>
      </div>
    </div>
  );
}

function ActionBar({ repoId, session, enabled, approvedAt, onSubmitted }: { repoId: string; session: ConversationSessionInfo; enabled: boolean; approvedAt: string | null; onSubmitted: (event: ConversationEventInfo) => void }) {
  const { t } = useTranslation();
  const [pending, setPending] = useState<ConversationActionKind | null>(null);
  const [note, setNote] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const intentSha = session.intent_sha ?? "";
  const specSha = session.spec_sha ?? "";
  // Before the approval only the two actions that lead to it make sense: a clarification, and the approval
  // itself. Once this exact version is approved the approval is done, and the later actions (accepting a
  // risk, accepting the result) are put away behind "More actions" instead of standing there as if pending.
  const [showMore, setShowMore] = useState(false);
  const offered: ConversationActionKind[] = approvedAt ? (showMore ? ["clarification", "risk_approval", "acceptance"] : []) : ["clarification", "approval"];

  async function confirm() {
    if (!pending) return;
    setSubmitting(true);
    setError(null);
    try {
      const event = await submitConversationAction(repoId, session.id, crypto.randomUUID(), pending, intentSha, specSha, note.trim() ? { text: note.trim() } : undefined);
      onSubmitted(event);
      setPending(null);
      setNote("");
    } catch (e) {
      setError(String(e));
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <div className="mt-3 rounded-lg border bg-muted/30 p-3">
      <div className="flex flex-wrap items-center gap-2">
        <span className="text-xs text-muted-foreground">
          {t("repo_conversation_page.actions.version", { intent: shortSha(intentSha), spec: shortSha(specSha) })}
        </span>
        <div className="ml-auto flex flex-wrap gap-1.5">
          {approvedAt && (
            <>
              <Badge variant="outline" className="border-green-600/40 text-green-700 dark:text-green-500" data-testid="version-approved">
                {t("repo_conversation_page.actions.approved", { time: new Date(approvedAt).toLocaleString() })}
              </Badge>
              <Button variant="ghost" size="sm" onClick={() => { setShowMore((v) => !v); setPending(null); }}>
                {showMore ? t("repo_conversation_page.actions.fewer") : t("repo_conversation_page.actions.more")}
              </Button>
            </>
          )}
          {offered.map((action) => (
            <Button
              key={action}
              variant={pending === action ? "default" : "outline"}
              size="sm"
              disabled={!enabled || submitting}
              onClick={() => {
                setPending(pending === action ? null : action);
                setError(null);
              }}
            >
              {t(`repo_conversation_page.actions.${action}`)}
            </Button>
          ))}
        </div>
      </div>
      {!enabled && <p className="mt-2 text-xs text-muted-foreground">{t("repo_conversation_page.actions.owner_only")}</p>}
      {pending && (
        <div className="mt-3 flex flex-col gap-2">
          <p className="text-sm">
            {t("repo_conversation_page.actions.confirm", { action: t(`repo_conversation_page.actions.${pending}`), intent: shortSha(intentSha), spec: shortSha(specSha) })}
          </p>
          <Textarea
            value={note}
            onChange={(e) => setNote(e.target.value)}
            placeholder={t(pending === "clarification" ? "repo_conversation_page.actions.clarification_placeholder" : "repo_conversation_page.actions.note_placeholder")}
            className="min-h-16"
          />
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
          <div className="flex justify-end gap-2">
            <Button variant="ghost" size="sm" onClick={() => setPending(null)} disabled={submitting}>
              {t("repo_conversation_page.actions.cancel")}
            </Button>
            <Button size="sm" onClick={() => void confirm()} disabled={submitting || (pending === "clarification" && !note.trim())}>
              {t("repo_conversation_page.actions.submit")}
            </Button>
          </div>
        </div>
      )}
    </div>
  );
}

export function ConversationEventRow({ repoId, event, isMine, actorName, locale, question, onAskAgain }: { repoId: string; event: ConversationEventInfo; isMine: boolean; actorName: string; locale: string; question?: QuestionInfo; onAskAgain?: (text: string) => void }) {
  const { t } = useTranslation();
  const time = new Date(event.created_at).toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit" });

  const payload = (typeof event.payload === "object" && event.payload !== null ? event.payload : {}) as Record<string, unknown>;
  const writtenByAgentRun = typeof payload.agent_run_id === "string";

  // What an agent writing a proposal did. These are not answers of an explorer and carry no sources:
  // drawn as sources they read as "no source used", and the questions the agent asked stayed hidden.
  const proposalAction = (event.kind === "provenance" || event.kind === "request") && typeof payload.action === "string" && payload.action.startsWith("proposal_") ? payload.action : null;
  if (proposalAction === "proposal_input_needed" && event.kind === "request") {
    const questions = Array.isArray(payload.questions) ? (payload.questions as unknown[]).map(String) : [];
    return (
      <li className="rounded-md border border-amber-600/40 bg-amber-50 px-3 py-2 text-sm dark:bg-amber-950/30" data-testid="proposal-input-needed">
        <p className="mb-1 flex items-center gap-1 text-xs font-medium"><Bot className="size-3.5" />{t("repo_conversation_page.agent_proposal.input_needed")}<span className="ml-auto text-muted-foreground">{time}</span></p>
        <ul className="list-disc pl-5">
          {questions.map((question, index) => <li key={index} className="whitespace-pre-wrap">{question}</li>)}
        </ul>
        <p className="mt-1.5 text-xs text-muted-foreground">{t("repo_conversation_page.agent_proposal.input_needed_hint")}</p>
      </li>
    );
  }
  if (proposalAction === "proposal_failed" && event.kind === "provenance") {
    // The run ended without a proposal: said in the conversation, with the reason the run reported.
    const run = typeof payload.agent_run_id === "string" ? payload.agent_run_id.slice(0, 8) : "";
    const summary = typeof payload.summary === "string" ? payload.summary : "";
    return (
      <li className="rounded-md border border-destructive/40 bg-destructive/5 px-3 py-2 text-xs" data-testid="proposal-event-proposal_failed">
        <p className="flex items-center gap-1 font-medium text-destructive"><AlertCircle className="size-3.5" />{t("repo_conversation_page.proposal_failed_event", { run })}<span className="ml-auto text-muted-foreground">{time}</span></p>
        {summary && <p className="mt-1 whitespace-pre-wrap text-muted-foreground">{summary}</p>}
      </li>
    );
  }
  if (proposalAction && event.kind === "provenance") {
    const run = typeof payload.agent_run_id === "string" ? payload.agent_run_id.slice(0, 8) : "";
    const mergeRequestId = typeof payload.merge_request_id === "string" ? payload.merge_request_id : null;
    return (
      <li className="flex items-center gap-2 px-2 py-1 text-xs text-muted-foreground" data-testid={`proposal-event-${proposalAction}`}>
        <FileCode className="size-3.5 shrink-0" />
        <span>{t(`repo_conversation_page.agent_proposal.event_${proposalAction}`, { defaultValue: proposalAction, run })}</span>
        {mergeRequestId && <Link className="underline" to={`/repos/${repoId}/merge-requests/${mergeRequestId}`}>{t("repo_conversation_page.agent_proposal.open_merge_request")}</Link>}
        <span className="ml-auto shrink-0">{time}</span>
      </li>
    );
  }

  // What an explore run published. The platform sets `agent_run_id` only
  // after checking the run is the one answering a question asked in this
  // conversation, so the marker can be trusted (a plain event cannot carry it).
  if (writtenByAgentRun && event.kind === "tool") {
    const name = String(payload.name ?? "").replace(/^mcp__/, "");
    const args = payload.arguments && typeof payload.arguments === "object" ? Object.entries(payload.arguments as Record<string, unknown>).filter(([key]) => key !== "repo_id").map(([key, value]) => `${key}=${typeof value === "string" ? value : JSON.stringify(value)}`).join(" ") : "";
    return (
      <li className="flex items-center gap-2 px-2 py-1 text-xs text-muted-foreground">
        <Wrench className="size-3.5 shrink-0" />
        <span className="font-mono font-medium">{name}</span>
        <span className="min-w-0 truncate font-mono">{args}</span>
        <span className={`shrink-0 ${payload.ok === true ? "text-green-700 dark:text-green-500" : "text-destructive"}`}>
          {payload.ok === true ? t("repo_conversation_page.explore.tool_ok", { count: Number(payload.sources_found ?? 0) }) : t("repo_conversation_page.explore.tool_failed")}
        </span>
        <span className="ml-auto shrink-0">{time}</span>
      </li>
    );
  }
  if (writtenByAgentRun && event.kind === "provenance") {
    const sources = Array.isArray(payload.sources) ? (payload.sources as Array<Record<string, unknown>>) : [];
    return (
      <li className="rounded-md border bg-muted/30 px-3 py-2 text-xs">
        <div className="flex items-center gap-2">
          <FileCode className="size-3.5 shrink-0 text-muted-foreground" />
          <span className="font-medium">{t("repo_conversation_page.explore.sources")}</span>
          <span className={payload.grounded === true ? "text-green-700 dark:text-green-500" : "text-amber-700 dark:text-amber-500"}>
            {payload.grounded === true ? t("repo_conversation_page.explore.grounded", { count: sources.length }) : t("repo_conversation_page.explore.ungrounded")}
          </span>
        </div>
        {sources.length > 0 && <SourceList sources={sources} />}
      </li>
    );
  }
  if (writtenByAgentRun && event.kind === "message" && payload.role === "agent") {
    const answer = typeof payload.text === "string" ? payload.text : "";
    const unverified = typeof payload.unverified_model_text === "string" && payload.unverified_model_text ? payload.unverified_model_text : null;
    return (
      <li className="flex justify-start">
        <div className={`min-w-0 max-w-[92%] rounded-lg border px-3 py-2 ${payload.grounded === true ? "border-green-600/40 bg-green-50 dark:bg-green-950/30" : "border-amber-600/40 bg-amber-50 dark:bg-amber-950/30"}`}>
          <p className="mb-0.5 flex items-center gap-1 text-xs font-medium opacity-80">
            <Bot className="size-3.5" />
            {t("repo_conversation_page.explore.explorer")}
            <span className={payload.grounded === true ? "text-green-700 dark:text-green-500" : "text-amber-700 dark:text-amber-500"}>
              · {payload.grounded === true ? t("repo_conversation_page.explore.answer_grounded") : t("repo_conversation_page.explore.answer_ungrounded")}
            </span>
          </p>
          <Markdown className="text-sm break-words [&_pre]:overflow-x-auto">{answer}</Markdown>
          {unverified && (
            <details className="mt-2 text-xs">
              <summary className="cursor-pointer text-muted-foreground">{t("repo_conversation_page.explore.unverified_summary")}</summary>
              <p className="mt-1 whitespace-pre-wrap text-muted-foreground">{unverified}</p>
            </details>
          )}
          <p className="mt-0.5 text-right text-[10px] text-muted-foreground">{time}</p>
        </div>
      </li>
    );
  }

  if (event.kind !== "message") {
    // A typed action lands as `kind: "request"` with an `action` key --
    // shown as what it is, with the exact version it was accepted for.
    if (event.kind === "request" && typeof payload.action === "string") {
      const note = typeof (payload.payload as { text?: unknown } | undefined)?.text === "string" ? (payload.payload as { text: string }).text : null;
      return (
        <li className="flex flex-wrap items-center gap-2 rounded-md border bg-muted/40 px-3 py-1.5 text-xs">
          <ShieldCheck className="size-3.5 shrink-0 text-green-600" />
          <span className="font-medium">{t(`repo_conversation_page.actions.${payload.action}`, { defaultValue: payload.action })}</span>
          <span className="text-muted-foreground">{actorName}</span>
          <span className="font-mono text-muted-foreground">
            {shortSha(String(payload.intent_sha ?? ""))} · {shortSha(String(payload.spec_sha ?? ""))}
          </span>
          {note && <span className="w-full whitespace-pre-wrap">{note}</span>}
          <span className="ml-auto shrink-0 text-muted-foreground">{time}</span>
        </li>
      );
    }
    // `tool`/`provenance`/`request` events are the agent's own working
    // trace, not a chat bubble -- rendered as a compact system line so
    // the ordered protocol stays visible without pretending every event
    // is a human message.
    const Icon = event.kind === "tool" ? Wrench : event.kind === "provenance" ? FileCode : ShieldCheck;
    return (
      <li className="px-2 py-1 text-xs text-muted-foreground">
        {/* The raw payload is for whoever debugs the protocol: folded away
            by default, so a reader sees one quiet line, not a JSON wall. */}
        <details>
          <summary className="flex cursor-pointer list-none items-center gap-2">
            <Icon className="size-3.5 shrink-0" />
            <span className="font-medium">{t(`repo_conversation_page.event_kind.${event.kind}`)}</span>
            {typeof payload.action === "string" && <span className="truncate font-mono">{payload.action}</span>}
            {typeof payload.name === "string" && <span className="truncate font-mono">{payload.name}</span>}
            <span className="ml-auto shrink-0">{time}</span>
          </summary>
          <pre className="mt-1 max-h-48 overflow-auto rounded border bg-muted/40 p-2 font-mono text-[11px] whitespace-pre-wrap">{JSON.stringify(event.payload, null, 2)}</pre>
        </details>
      </li>
    );
  }

  const text = typeof event.payload === "object" && event.payload !== null && "text" in event.payload ? String((event.payload as { text: unknown }).text) : JSON.stringify(event.payload);

  return (
    <li className={`flex ${isMine ? "justify-end" : "justify-start"}`}>
      <div className={`min-w-0 max-w-[90%] rounded-lg px-3 py-2 ${isMine ? "bg-primary text-primary-foreground" : "bg-muted"}`}>
        {!isMine && <p className="mb-0.5 text-xs font-medium opacity-70">{actorName}</p>}
        {isMine ? <p className="whitespace-pre-wrap text-sm">{text}</p> : <Markdown className="text-sm break-words [&_pre]:overflow-x-auto">{text}</Markdown>}
        <p className={`mt-0.5 text-right text-[10px] ${isMine ? "opacity-70" : "text-muted-foreground"}`}>{time}</p>
        {question && question.status !== "answered" && (
          <QuestionStatusLine question={question} onAskAgain={onAskAgain ? () => onAskAgain(text) : undefined} />
        )}
      </div>
    </li>
  );
}

/// A run of tool calls this long folds into one summary line.
const TOOL_GROUP_MIN = 4;

function isAgentToolCall(event: ConversationEventInfo): boolean {
  const payload = event.payload as { agent_run_id?: unknown } | null;
  return event.kind === "tool" && typeof payload === "object" && payload !== null && typeof payload.agent_run_id === "string";
}

/// Consecutive tool calls of an agent run, grouped: a real explore run
/// makes dozens of searches before it answers, and one line per call
/// buried the question and the answer between them. A short run stays
/// as it is.
function groupToolCalls(events: ConversationEventInfo[]): (ConversationEventInfo | ConversationEventInfo[])[] {
  const blocks: (ConversationEventInfo | ConversationEventInfo[])[] = [];
  let run: ConversationEventInfo[] = [];
  const flush = () => {
    if (run.length >= TOOL_GROUP_MIN) blocks.push(run);
    else blocks.push(...run);
    run = [];
  };
  for (const event of events) {
    if (isAgentToolCall(event)) run.push(event);
    else {
      flush();
      blocks.push(event);
    }
  }
  flush();
  return blocks;
}

function ToolCallGroup({ calls, renderRow }: { calls: ConversationEventInfo[]; renderRow: (event: ConversationEventInfo) => ReactNode }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const failed = calls.filter((e) => (e.payload as { ok?: unknown }).ok !== true).length;
  return (
    <li className="flex flex-col">
      <button type="button" className="flex items-center gap-2 px-2 py-1 text-left text-xs text-muted-foreground hover:text-foreground" onClick={() => setOpen((v) => !v)} aria-expanded={open}>
        <Wrench className="size-3.5 shrink-0" />
        <span className="font-medium">{t("repo_conversation_page.explore.tool_calls", { count: calls.length })}</span>
        {failed > 0 && <span className="text-destructive">{t("repo_conversation_page.explore.tool_calls_failed", { count: failed })}</span>}
        <span className="underline underline-offset-2">{open ? t("repo_conversation_page.explore.tool_calls_hide") : t("repo_conversation_page.explore.tool_calls_show")}</span>
      </button>
      {open && <ul className="flex flex-col gap-1">{calls.map(renderRow)}</ul>}
    </li>
  );
}

/// How many sources an explorer's answer shows before "show all".
const SOURCES_PREVIEW = 5;

/// The files an explorer read for one answer. A real run can cite dozens
/// (found live: a 40-file wall pushed the answer itself off screen), so
/// the first few are shown and the rest open on request.
function SourceList({ sources }: { sources: Array<Record<string, unknown>> }) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const shown = expanded ? sources : sources.slice(0, SOURCES_PREVIEW);
  const hidden = sources.length - shown.length;
  return (
    <>
      <ul className="mt-1.5 flex flex-col gap-0.5 font-mono">
        {shown.map((source, index) => (
          <li key={index} className="truncate">
            <span className="text-muted-foreground">{String(source.kind)} </span>
            {String(source.reference)}
            {typeof source.revision === "string" && source.revision ? <span className="text-muted-foreground"> @{shortSha(source.revision)}</span> : null}
          </li>
        ))}
      </ul>
      {(hidden > 0 || (expanded && sources.length > SOURCES_PREVIEW)) && (
        <button type="button" className="mt-1 text-muted-foreground underline underline-offset-2 hover:text-foreground" onClick={() => setExpanded((v) => !v)}>
          {hidden > 0 ? t("repo_conversation_page.explore.sources_more", { count: hidden }) : t("repo_conversation_page.explore.sources_less")}
        </button>
      )}
    </>
  );
}

/// How often the page asks the platform what is happening to unanswered questions.
const QUESTION_POLL_MS = 3000;

/// Under a question that has no answer yet: what is happening to it. A question
/// nobody picked up (`stuck`) says so instead of looking "sent", and can be asked
/// again as a new question.
function QuestionStatusLine({ question, onAskAgain }: { question: QuestionInfo; onAskAgain?: () => void }) {
  const { t } = useTranslation();
  const canAskAgain = (question.status === "stuck" || question.status === "failed") && onAskAgain;
  return (
    <p className="mt-1 flex flex-wrap items-center gap-2 border-t border-current/20 pt-1 text-xs opacity-90" role="status" data-question-status={question.status}>
      <span>{t(`repo_conversation_page.question.${question.status}`, { seconds: question.waiting_seconds })}</span>
      {canAskAgain && (
        <button type="button" className="underline underline-offset-2" onClick={onAskAgain}>
          {t("repo_conversation_page.question.ask_again")}
        </button>
      )}
    </p>
  );
}
