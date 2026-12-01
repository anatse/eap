# Why

Пользователь запросил managed AI-ревью MR с выбором моделей, skills, порядка запуска и модели синтезатора (message:1), затем выбрал title tag `AI Review` как MVP (message:6, message:8). Платформа уже поддерживает MR-комментарии с diff-якорями (`crates/metadata/src/commit_comment.rs:24-44`), review tasks (`web/src/pages/MergeRequestDetailPage.tsx:1036-1055`) и managed execution/skills (`openspec/specs/managed-agent-execution/spec.md:10-62`, `openspec/specs/agent-tool-skills/spec.md:24-55`). Capability code-review уже описывает комментарии и follow-up tasks (`openspec/specs/code-review/spec.md:1-25`, `:150-195`).

MR-контракт пока не содержит labels, а обновление ограничено title и description (`apps/server/src/merge_requests.rs:148-173`, `:712-740`), что подтверждает выбранный title tag без расширения labels-инфраструктуры. Token usage учитывается через самоотчёт harness (`crates/metadata/src/agent_run.rs:238-258`), поэтому общий бюджет следует проверять до model calls.

# What changes

Расширить capability `code-review`: добавить выключенное по умолчанию repo-level правило, title-tag trigger, durable generation/очередь, managed read-only reviewer/synthesizer orchestration, общий pre-flight token budget, проверку finding anchors и безопасную публикацию сводки/опциональных задач. Перед публикацией повторно проверять актуальные title, SHA, статус MR и отмену. По умолчанию — одна сводка без inline, только major/critical; follow-up tasks выключены, при включении требуют отдельного разрешения и создаются только для critical. Дедупликация задач использует fingerprint без SHA/generation, старые сводки помечаются с durable idempotency.

Вне v1: labels, команды в комментариях, несколько правил на репозиторий, inline-комментарии, автоматические approve и merge.

# Impact

Затронуты capability `code-review`, repo-настройки, MR event ingestion/dispatch, PostgreSQL, managed orchestration, комментарии/tasks и UI. Используются существующие managed execution, skills и review primitives; зависимость от других change не требуется.