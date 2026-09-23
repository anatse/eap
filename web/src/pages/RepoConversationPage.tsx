import { useEffect, useRef, useState } from "react";
import { AlertCircle, ArrowUp, FileCode, ShieldCheck, Wrench } from "lucide-react";
import { useTranslation } from "react-i18next";
import { Link, useParams } from "react-router";
import { type ConversationEventInfo, appendConversationMessage, getCurrentUser, listConversationEvents } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Breadcrumb, BreadcrumbItem, BreadcrumbLink, BreadcrumbList, BreadcrumbPage, BreadcrumbSeparator } from "@/components/ui/breadcrumb";
import { Button } from "@/components/ui/button";
import { Textarea } from "@/components/ui/textarea";
import { useRepoDisplayName } from "@/lib/useRepoDisplayName";
import { resolveDisplayName, useUserDirectory } from "@/lib/userDirectory";

const POLL_INTERVAL_MS = 2000;

/// `mvp-ai-programming-path` task 3.1's own ordered protocol events
/// (message/tool/provenance/request), read live off the durable store --
/// polling `after_sequence` rather than the raw SSE endpoint, so a lost
/// connection is just a missed poll, never a lost or duplicated event
/// (the store's own idempotency key is what actually protects a message,
/// same reasoning `conversation_session_and_events_survive_a_simulated_
/// server_restart`'s own doc gives for why durability lives in Postgres,
/// not in the client's own connection).
export function RepoConversationPage() {
  const { t, i18n } = useTranslation();
  const { repoId = "", sessionId = "" } = useParams<{ repoId: string; sessionId: string }>();
  const repoName = useRepoDisplayName(repoId);
  const usersBySub = useUserDirectory();
  const [mySubject, setMySubject] = useState<string | null>(null);

  const [events, setEvents] = useState<ConversationEventInfo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [draft, setDraft] = useState("");
  const [sending, setSending] = useState(false);
  const cursorRef = useRef(0);
  const bottomRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    setEvents(null);
    cursorRef.current = 0;
    let cancelled = false;

    async function poll() {
      try {
        const next = await listConversationEvents(repoId, sessionId, cursorRef.current);
        if (cancelled || next.length === 0) return;
        cursorRef.current = next[next.length - 1].sequence;
        setEvents((prev) => [...(prev ?? []), ...next]);
      } catch (e) {
        if (!cancelled) setError(String(e));
      }
    }

    void (async () => {
      await poll();
      if (!cancelled && events === null) setEvents((prev) => prev ?? []);
    })();
    const interval = setInterval(() => void poll(), POLL_INTERVAL_MS);
    return () => {
      cancelled = true;
      clearInterval(interval);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [repoId, sessionId]);

  useEffect(() => {
    bottomRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [events]);

  useEffect(() => {
    getCurrentUser()
      .then((user) => setMySubject(user.subject))
      .catch(() => setMySubject(null));
  }, []);

  async function send() {
    const text = draft.trim();
    if (!text) return;
    setSending(true);
    setError(null);
    // The idempotency key a retried request (a flaky connection, a
    // double click before the button disabled) reuses -- task 3.1's own
    // "duplicate client id не дублирует сообщение" is what makes this
    // safe rather than merely optimistic.
    const clientEventId = crypto.randomUUID();
    try {
      const event = await appendConversationMessage(repoId, sessionId, clientEventId, text);
      cursorRef.current = Math.max(cursorRef.current, event.sequence);
      setEvents((prev) => [...(prev ?? []), event]);
      setDraft("");
    } catch (e) {
      setError(String(e));
    } finally {
      setSending(false);
    }
  }

  return (
    <div className="mx-auto flex h-[calc(100vh-2rem)] max-w-3xl flex-col px-4 py-8">
      <div className="mb-4">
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

function ConversationEventRow({ event, isMine, actorName, locale }: { event: ConversationEventInfo; isMine: boolean; actorName: string; locale: string }) {
  const { t } = useTranslation();
  const time = new Date(event.created_at).toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit" });

  if (event.kind !== "message") {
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
