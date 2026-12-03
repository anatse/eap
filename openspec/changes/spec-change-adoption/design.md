# Design — правило adoption по источнику change

## 1. Развилка (решено)

Развилка: как отличать change, порождённый внутренним intent/spec диалогом, от пришедшего извне, и что считать подтверждением для второго. Решение принимает Opus, называет вслух и записывает здесь; дальше работа идёт на Sonnet.

**Признак пути:** наличие внутренней intent/spec беседы, породившей change (source conversation сессия — ср. `product_process_execution.conversation_session_id`, `db/changelogs/0186-product-process-git-discovery-start.sql`). Наличие сессии = внутренний путь; отсутствие = внешний.

**Подтверждение:**
- Внутренний путь: одобрение человеком точной версии — запись `conversation_version_approval` с `approved_kind='human'` для пары `intent_sha`/`spec_sha` (`db/changelogs/0128-conversation-version-approval.sql`, `db/changelogs/0231-conversation-approval-kind.sql`). Ровно это и есть «предварительное одобрение точной версии перед запуском».
- Внешний путь: диалог не создаётся; подтверждение — актуальный proposal/spec, принятый человеком через review и merge MR (слитый proposal MR / `approved_proposal_commit_sha`, ср. `REQ-EVK-001`). Никакого synthetic диалога и никакого approval беседы.

## 2. Source pin для внешнего change

Выбранный вариант: source pin = коммит, принятый человеком (merge коммит proposal/spec MR или `approved_proposal_commit_sha` из плана исполнения). Неразрешимый pin — отказ adoption (`Error::Conflict`/`NotFound`), а не выбор default tip.

Отклонённые варианты:
- pin на default-branch tip — не подтверждает принятую человеком версию и позволяет adoption непроверенного содержимого;
- pin, синтезированный платформой — это synthetic approval в другой форме.

## 3. Проверка tasks.md на закреплённой версии

Adoption должен читать фактический `tasks.md` на source pin и сверять исходную checklist и содержимое задач с тем, что материализуется (`crates/spec/src/adoption_binding.rs`). При расхождении — отказ. Контроль после merge не ослабляется: проверка только добавляет сверку содержимого, не отменяет review/merge и не автопринимает change.

## 4. Никаких synthetic approvals

Ни на одном пути платформа не пишет approval «за человека». Внутренний путь требует реального `approved_kind='human'`; внешний путь опирается на фактический merge MR, а не на сгенерированную запись одобрения.