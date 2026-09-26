# Архитектурный аудит: доказательства и ограничения

Дата: 26.09.2026. Baseline: `e0b7251bc06fd113cd684dad7441c7826c0ba8d5`. Номера строк относятся к этому коммиту, а не будущему master.

## Метод и охват

Проверены критические пути авторизации REST/MCP, merge gate, task/outbox, Dev lease/deployment, потребители architecture.yaml, карта спецификаций, миграции и backup helper. Это риск-ориентированный статический аудит, **не исчерпывающая проверка всего Rust/React кода и всех выполненных сценариев**. UI, производительность, HA/Kata, disaster recovery и поведение реального Jenkins не испытаны. Изложенные regression tests — задания для реализации, не выданные за выполненные тесты.

## Что подтверждено проверками

- Root worktree очищен только от двух уже влитых копий MCP payload fix и fast-forward обновлён; документационный commit сохранён отдельно.
- `cargo metadata --no-deps --offline`: прямые non-dev workspace зависимости git → common/storage, storage → common, secrets → common; выбранные leaf boundaries сохранены.
- Статический разбор реального changelog-master.xml: 149 includes, 149 SQL, нет missing/unregistered/duplicate includes. Реальный Liquibase fresh/upgrade не запускался.
- Проверка реальных architecture sources: docker-compose.yml, docker-compose.demo.yml, k8s/dev-stack, scripts/run-agent-controller-k8s.sh существуют; scripts/run-platform.sh отсутствует.
- MCP capabilities: source SHA совпадает с baseline, parse_error=null, 7 capabilities / 77 requirements. Это подтверждает свежесть парсинга, не исполнимость deployment binding.
- Поиск `assert_fence(` в apps/crates нашёл только определение, не вызовы.

## Реестр

Проверка оформления предложения: 12 уникальных выделенных ID в нормативных
HTML-комментариях, 12 requirements/scenarios, 12 открытых задач, локальные ссылки
proposal разрешаются. `git diff --check` без ошибок. Это структурная проверка
документа, не запуск production OpenSpec parser и не приёмка продукта.

### AUD-001 — Принадлежность Dev lease (P0)

**Контракт:** architecture-driven-dev-verification / REQ-ADV-003,008; граница repository ACL.

**Исходники:** `apps/server/src/verification_lease.rs:115; :77–91`.

**Наблюдение:** release_lease проверяет Write на repo из URL, но release выбирает и изменяет lease только по UUID. Проверки равенства lease.repo_id и URL repo в этом пути нет.

**Последствие и уверенность:** Писатель репозитория A, знающий UUID lease B, может затронуть чужой стенд и получить данные lease. Статически подтверждён разрыв проверки; запрос к чужому live lease не выполнялся.

**Предлагаемое изменение:** Все пользовательские операции над lease MUST проверять принадлежность ресурса и права на его scope до чтения защищённых данных и изменения состояния.

**Доказательство закрытия:** Запрос release через URL A с lease B MUST быть отклонён без изменения B и без продвижения его очереди; владелец B может освободить свой lease.

### AUD-002 — Единая авторизация REST и MCP (P0)

**Контракт:** agent-native-sdd / REQ-AGENT-SDD-010; запрет самостоятельного merge в рабочем соглашении. Полная transport parity — предлагаемое усиление.

**Исходники:** `apps/server/src/merge_requests.rs:1187–1204,1270; apps/server/src/authn.rs:58–80; crates/auth/src/authz.rs:721–745`.

**Наблюдение:** REST merge проверяет Repo Write, но не вид токена и разрешение агентского действия. Authorizer проверяет repo_ids; tool_allowlist/path_globs оставлены gateway. Общего соответствующего middleware в main.rs:1747–1800 не обнаружено.

**Последствие и уверенность:** При наличии Write у субъекта ограниченный агентский PAT потенциально достигает merge по REST, несмотря на ограничения MCP. Это вывод по цепочке исходников, а не подтверждённая эксплуатация действующим PAT.

**Предлагаемое изменение:** Ограничения агентского principal MUST применяться на уровне бизнес-действия независимо от транспорта; агентский токен MUST NOT самостоятельно выполнять human-only merge.

**Доказательство закрытия:** Один ограниченный PAT вызывает запрещённое действие через REST и MCP: оба пути отказывают без эффекта. Разрешённый controller lifecycle продолжает работать; человеческий merge с достаточными правами разрешён.

### AUD-003 — Слияние именно проверенного SHA (P1)

**Контракт:** code-review; проверка текущей ревизии перед merge и целостность Git/metadata.

**Исходники:** `apps/server/src/merge_requests.rs:885–888,1295–1340`.

**Наблюдение:** Gate читает source_tip_for_gate, затем merge_one повторно разрешает source branch после await. CAS защищает target ref, но не тождество проверенного и сливаемого source SHA.

**Последствие и уверенность:** Если source изменился A→B между gate и merge, вердикт для A может обслужить B. Нужен детерминированный race test, включая fork. Отдельно update_ref:1340 предшествует merge_into:1359: сбой БД требует восстановления состояния MR.

**Предлагаемое изменение:** Merge MUST использовать точный source SHA, на котором вычислен gate; изменение входов MUST приводить к повторной проверке либо конфликту. После Git/DB partial failure MUST существовать идемпотентное восстановление результата.

**Доказательство закрытия:** Барьер после gate позволяет продвинуть source к B: B не сливается по checks A. Инъекция сбоя БД после ref update при повторе не создаёт второй merge и восстанавливает MR.

### AUD-004 — Атомарность task transition и outbox (P1)

**Контракт:** ARCHITECTURE.md §2.4/4.2; task-webhooks REQ-TWH-002 пока НЕ считается принятой capability.

**Исходники:** `apps/server/src/agent_tasks.rs:71–103,455–563; crates/agentgw/src/lib.rs:1946–1981`.

**Наблюдение:** Task transition уже committed перед best-effort публикацией. Ошибка INSERT outbox логируется. REST и MCP отдельно конструируют событие. Dedup created-event:107–128 не объединяет task и event в одну транзакцию.

**Последствие и уверенность:** Crash/error между commit и событием теряет уведомление; relay не восстановит строку, которой нет. Это не доказательство безвозвратной потери самой задачи: polling может её найти.

**Предлагаемое изменение:** Изменение задачи и обязательное доменное событие MUST фиксироваться атомарно; REST и MCP MUST использовать одну версионируемую форму события и идемпотентный ключ.

**Доказательство закрытия:** Ошибка записи outbox откатывает переход; успешный commit оставляет ровно одно логическое событие. Повтор доставки безопасен. Тест проходит через реальные repository/SQL пути обоих транспортов.

### AUD-005 — Unknown не означает завершение внешней операции (P1)

**Контракт:** architecture-driven-dev-verification REQ-ADV-003…006 (8/8); agent-work-continuity REQ-AWC-005,006 (12/12).

**Исходники:** `apps/server/src/dev_verification.rs:138–151,173–190; apps/server/src/verification_lease.rs:95–98`.

**Наблюдение:** Unknown освобождает lease; trigger/journal error также освобождает его после возможного remote side effect. CheckStatus::Completed выставляется и при незавершённом наблюдении. Ошибка UPDATE сессии подавлена .ok(). assert_fence найден только в объявлении.

**Последствие и уверенность:** Следующая операция может войти на ещё занятый стенд; результат и состояние сессии расходятся. Передача epoch в параметры Jenkins сама по себе не доказывает enforcement внешним исполнителем.

**Предлагаемое изменение:** Unknown MUST сохранять блокировку либо явный карантин до reconciliation/fenced cleanup. Check run MUST отражать реальную фазу. Устаревший epoch MUST NOT публиковать валидный результат.

**Доказательство закрытия:** Jenkins принял запрос, ответ потерян: второй deploy не запускается. После рестарта reconciler находит исходную операцию. Stale status callback отвергается; сбой journal не скрывается.

### AUD-006 — Неизменяемый deployment snapshot (P1)

**Контракт:** architecture-driven-dev-verification REQ-ADV-001,002,006.

**Исходники:** `apps/server/src/dev_verification.rs:68–117,134–137,165–170; db/changelogs/0131-dev-verification-session.sql`.

**Наблюдение:** Проверяется наличие plan в repo и параметра code_sha, но не связь выполняемой ревизии с разрешённым планом. Binding читается заново при status. В сессии нет полного снимка provider/config binding.

**Последствие и уверенность:** Изменение архитектуры между trigger/status может переключить источник наблюдения. Наличие строки code_sha не доказывает проверку утверждённого результата реализации.

**Предлагаемое изменение:** Сессия MUST хранить неизменяемый снимок code/config revisions, deployment binding и provider identity. Ревизия реализации MUST быть допустима для данного плана; status MUST использовать исходный snapshot.

**Доказательство закрытия:** Binding изменён после trigger: status обращается к исходной операции. SHA другого плана отклонён до эффекта. Допустимый implementation commit не обязан равняться исходному proposal commit.

### AUD-007 — Ресурсная идентичность общего Dev (P1)

**Контракт:** architecture-driven-dev-verification REQ-ADV-003; shared deployment environment.

**Исходники:** `apps/server/src/dev_verification.rs:114; apps/server/src/verification_lease.rs:57–87,102–108`.

**Наблюдение:** Ключ repo:{id}:environment:{name} различается у двух repo, использующих один физический Dev. Низкоуровневый API принимает scope строкой. Request/release берут advisory/row locks в разном порядке.

**Последствие и уверенность:** Возможны параллельные операции на одном внешнем ресурсе; lock-order создаёт риск deadlock (не воспроизведён). Дедлайн queued lease начинает идти до promotion: нужна явная семантика срока ожидания/владения.

**Предлагаемое изменение:** Общий deployment resource MUST иметь стабильную авторизуемую идентичность независимо от repo. Владение MUST обеспечиваться fencing; acquisition/release MUST использовать согласованный порядок блокировок и раздельные сроки ожидания/владения.

**Доказательство закрытия:** Два repo на одном target сериализуются, разные targets работают параллельно. Произвольный scope чужого target запрещён. Продвинутый из очереди lease получает корректный срок владения.

### AUD-008 — Проверяемая исполнимость architecture.yaml (P1)

**Контракт:** Структурированная architecture.yaml и architecture-driven-dev-verification; свежесть MCP projection не гарантирует семантическую полноту.

**Исходники:** `architecture.yaml:171–179; crates/architecture/src/dialect.rs:91–112; apps/server/src/architecture_import.rs:335–375; apps/server/src/dev_verification.rs:110`.

**Наблюдение:** scripts/run-platform.sh отсутствует (реальный файл run-platform.sh в корне). Декодер не поддерживает объявленные kubernetes/shell dialects. Dev verification принимает jenkins, модель объявляет local-kubernetes. Import пропускает ошибки источников с warning.

**Последствие и уверенность:** Структурно успешная проекция не доказывает возможность выполнить объявленный deployment. Это drift репозитория и потребителя, не требование немедленно писать shell executor.

**Предлагаемое изменение:** Architecture validation MUST проверять реальные пути, поддерживаемые dialects/adapters и обязательные bindings. Неразрешённый operational source MUST давать явный incomplete/error, а не видимость пригодного deployment.

**Доказательство закрытия:** Тест читает настоящий architecture.yaml. Удаление source/замена dialect/adapter делает его красным. Reference-only источники явно отличены от исполняемых.

### AUD-009 — Честный статус спецификаций (P2)

**Контракт:** agent-native-sdd / REQ-AGENT-SDD-027 и lifecycle OpenSpec.

**Исходники:** `openspec/project.md:52–65,124–134; openspec/changes/agent-work-continuity/tasks.md; openspec/changes/architecture-driven-dev-verification/tasks.md`.

**Наблюдение:** Карта пишет 70 accepted requirements, свежая MCP projection содержит 77 в 7 capabilities. Managed checklist сейчас 3/9 против текста 9/9. Полностью отмеченные continuity/dev-verification остаются delta; continuity task 3.3 заявляет sync, принятого файла нет.

**Последствие и уверенность:** Чекбоксы, DB task lifecycle и accepted capability могут расходиться. Нельзя объявлять реализацию отсутствующей только по пустому чекбоксу, либо принятой только по зелёному task.

**Предлагаемое изменение:** Статус MUST различать implemented, verified, accepted и archived, с revision/evidence. Project map MUST сверяться с реальными capability и durable task status, а не заменять их ручными числами.

**Доказательство закрытия:** Расхождение checklist/DB/accepted выявляется отчётом без автозакрытия задач. Acceptance применяется через существующий lifecycle после проверки evidence.

### AUD-010 — Операционный restore и классификация dead code (P2)

**Контракт:** Cross-store backup целевой архитектуры; улучшение operational acceptance.

**Исходники:** `apps/server/src/backup.rs:1–43; ARCHITECTURE.md §4.11`.

**Наблюдение:** Backup module сам описан как не подключённый runtime API и подавляет dead_code; комментарий исключает BlobStore как будущую LFS, хотя LFS реализована. Это не доказывает отсутствия внешнего инфраструктурного backup.

**Последствие и уверенность:** Unit tests helper не являются операторским восстановлением всех stores. Blanket удаление allow также неверно: test oracle и planned adapter — разные категории.

**Предлагаемое изменение:** Backup/restore MUST иметь поддерживаемый операторский путь и согласованный inventory stores. Каждый project-owned allow(dead_code) MUST иметь обоснованную категорию и владельца/ссылку, либо быть удалён после проверки использования.

**Доказательство закрытия:** В чистой среде восстанавливаются выбранные Git/DB/blob данные с проверкой ссылочной целостности и задокументированным RPO/RTO. Потеря обязательного store делает drill красным; модельные кэши явно отделены от незаменимых данных.

### AUD-011 — Общие бизнес-команды вместо дублирования транспортов (P2)

**Контракт:** Слоистость ARCHITECTURE.md; git остаётся leaf относительно auth/metadata.

**Исходники:** `apps/server/src/main.rs; crates/agentgw/src/lib.rs:1946–1981; apps/server/src/agent_tasks.rs:71–103`.

**Наблюдение:** main.rs и agentgw/lib.rs около 12 тысяч строк каждый, включая тесты. Размер сам по себе не дефект; существенны две реализации event/authorization semantics, показанные выше.

**Последствие и уверенность:** Исправление одного транспорта оставляет второй с иной семантикой; direct SQL в gateway связывает транспорт с транзакциями.

**Предлагаемое изменение:** Общие изменяющие бизнес-команды SHOULD иметь одну transport-neutral реализацию authorization/transaction/events. Рефакторинг MUST сохранять leaf boundaries и публичные контракты.

**Доказательство закрытия:** Один вертикальный task transition выполняется из REST и MCP через общий use case; одинаковые права, ошибки и события доказаны contract tests. Новый microservice не требуется.

### AUD-012 — Проверки настоящих миграций и PR artifacts (P2)

**Контракт:** IMPLEMENTATION_PRINCIPLES §4b; улучшение upgrade safety, не найденная текущая поломка миграций.

**Исходники:** `crates/test-support/src/lib.rs:349–396; Makefile:123–125`.

**Наблюдение:** Проверка регистрации миграций уже есть. Test-support применяет SQL напрямую, а не Liquibase semantics/checksums. make pr не включает make test; ci включает. Текущий статический реестр чист: 149/149.

**Последствие и уверенность:** Прямой SQL тест не выявляет все ошибки upgrade/checksum уже применённой миграции. Не нужно дублировать имеющийся регистрационный тест новой копией.

**Предлагаемое изменение:** PR validation MUST включать быстрые проверки реальных artifacts; migration change MUST проверяться реальным Liquibase на fresh и supported-upgrade БД. Успех MUST NOT объявляться по пропущенной инфраструктурной проверке.

**Доказательство закрытия:** Мутация настоящего include ломает имеющийся тест; изменение уже применённого changeset обнаруживается upgrade job. SQL не переписывается в тестовую копию. Restore/upgrade БД изолированы от dogfood.
