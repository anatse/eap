import { useEffect, useRef, useState } from "react";
import { AlertCircle, ArrowUp, FileCode, ShieldCheck, Wrench } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useParams } from "react-router";
import {
  type ConversationActionKind,
  type ConversationEventInfo,
  type ConversationSessionInfo,
  ConversationStreamFatalError,
  appendConversationMessage,
  getConversationSession,
  getCurrentUser,
  streamConversationEvents,
  submitConversationAction,
} from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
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

const ACTIONS: ConversationActionKind[] = ["clarification", "approval", "risk_approval", "acceptance"];

function shortSha(sha: string): string {
  return sha.length > 8 ? sha.slice(0, 8) : sha;
}

/// `mvp-ai-programming-path` tasks 3.1/3.2: the ordered protocol events
/// (message/tool/provenance/request), read live off the durable store over
/// SSE. The stream reconnects on its own with `Last-Event-ID`, so a dropped
/// connection restores history instead of losing or duplicating it; the
/// durability itself lives in Postgres, not in this connection.
export function RepoConversationPage() {
  const { t, i18n } = useTranslation();
  const { repoId = "", sessionId = "" } = useParams<{ repoId: string; sessionId: string }>();
  const repoName = useRepoDisplayName(repoId);
  const usersBySub = useUserDirectory();
  const [mySubject, setMySubject] = useState<string | null>(null);
  const [session, setSession] = useState<ConversationSessionInfo | null>(null);

  const [events, setEvents] = useState<ConversationEventInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [reconnecting, setReconnecting] = useState(false);
  const [draft, setDraft] = useState("");
  const [sending, setSending] = useState(false);
  const bottomRef = useRef<HTMLDivElement>(null);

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

  useEffect(() => {
    bottomRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [events]);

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

  async function send() {
    const text = draft.trim();
    if (!text) return;
    setSending(true);
    setError(null);
    // The idempotency key a retried request reuses -- task 3.1's own
    // "duplicate client id не дублирует сообщение" is what makes this
    // safe rather than merely optimistic.
    const clientEventId = crypto.randomUUID();
    try {
      const event = await appendConversationMessage(repoId, sessionId, clientEventId, text);
      setEvents((prev) => mergeEvent(prev ?? [], event));
      setDraft("");
    } catch (e) {
      setError(String(e));
    } finally {
      setSending(false);
    }
  }

  const canAct = !!session && !!session.intent_sha && !!session.spec_sha && mySubject !== null && session.subject === mySubject;

  return (
    <div className="mx-auto flex h-[calc(100vh-2rem)] max-w-3xl flex-col px-4 py-8">
      <div className="mb-4 flex items-center justify-between gap-2">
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
      </div>

      {error && (
        <Alert variant="destructive" className="mb-4">
          <AlertCircle />
          <AlertTitle>{t("common.something_went_wrong")}</AlertTitle>
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      <div className="flex-1 overflow-y-auto rounded-lg border">
        {events === null && <div className="p-4 text-sm text-muted-foreground">{t("repo_conversation_page.loading")}</div>}
        {events && events.length === 0 && <div className="p-4 text-sm text-muted-foreground">{t("repo_conversation_page.empty")}</div>}
        {events && events.length > 0 && (
          <ul className="flex flex-col gap-1 p-3">
            {events.map((event) => (
              <ConversationEventRow
                key={event.id}
                event={event}
                isMine={event.actor_subject === mySubject}
                actorName={resolveDisplayName(usersBySub, event.actor_subject)}
                locale={i18n.language}
              />
            ))}
          </ul>
        )}
        <div ref={bottomRef} />
      </div>

      {session?.intent_sha && session.spec_sha && (
        <ActionBar
          repoId={repoId}
          session={session}
          enabled={canAct}
          onSubmitted={(event) => setEvents((prev) => mergeEvent(prev ?? [], event))}
        />
      )}

      <div className="mt-3 flex items-end gap-2">
        <Textarea
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey) {
              e.preventDefault();
              void send();
            }
          }}
          placeholder={t("repo_conversation_page.message_placeholder")}
          className="min-h-11 flex-1 resize-none"
          disabled={sending}
        />
        <Button size="icon" disabled={sending || !draft.trim()} onClick={() => void send()} aria-label={t("repo_conversation_page.send")}>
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
function ActionBar({ repoId, session, enabled, onSubmitted }: { repoId: string; session: ConversationSessionInfo; enabled: boolean; onSubmitted: (event: ConversationEventInfo) => void }) {
  const { t } = useTranslation();
  const [pending, setPending] = useState<ConversationActionKind | null>(null);
  const [note, setNote] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const intentSha = session.intent_sha ?? "";
  const specSha = session.spec_sha ?? "";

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
          {ACTIONS.map((action) => (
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

function ConversationEventRow({ event, isMine, actorName, locale }: { event: ConversationEventInfo; isMine: boolean; actorName: string; locale: string }) {
  const { t } = useTranslation();
  const time = new Date(event.created_at).toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit" });

  if (event.kind !== "message") {
    const payload = (typeof event.payload === "object" && event.payload !== null ? event.payload : {}) as Record<string, unknown>;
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
      <li className="flex items-center gap-2 px-2 py-1 text-xs text-muted-foreground">
        <Icon className="size-3.5 shrink-0" />
        <span className="font-medium">{t(`repo_conversation_page.event_kind.${event.kind}`)}</span>
        <span className="truncate font-mono">{JSON.stringify(event.payload)}</span>
        <span className="ml-auto shrink-0">{time}</span>
      </li>
    );
  }

  const text = typeof event.payload === "object" && event.payload !== null && "text" in event.payload ? String((event.payload as { text: unknown }).text) : JSON.stringify(event.payload);

  return (
    <li className={`flex ${isMine ? "justify-end" : "justify-start"}`}>
      <div className={`max-w-[80%] rounded-lg px-3 py-2 ${isMine ? "bg-primary text-primary-foreground" : "bg-muted"}`}>
        {!isMine && <p className="mb-0.5 text-xs font-medium opacity-70">{actorName}</p>}
        <p className="whitespace-pre-wrap text-sm">{text}</p>
        <p className={`mt-0.5 text-right text-[10px] ${isMine ? "opacity-70" : "text-muted-foreground"}`}>{time}</p>
      </div>
    </li>
  );
}
