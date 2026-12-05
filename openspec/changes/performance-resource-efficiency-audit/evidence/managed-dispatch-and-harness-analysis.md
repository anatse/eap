# Managed Dispatch & Harness Failure Analysis (P0.3a → dispatch/harness)

Основание: Owner Decision — Dispatch Failure Analysis GO, Historical Managed
Harness Failure Analysis GO; Paid Calibration HOLD; Production Fixes HOLD.
Живая платформа: `acf2c34d` (schema 0252). Fixture T1: `showcase-session-auth`
(`d3b25498…`), head `dae69aa461e1cd8c9ed1ea199c014219937d40b6`.

## 1. Безопасное состояние ожидающей задачи

Задача `e5a11858-4e37-42a7-be9d-051110db5664` (showcase) переведена в
`in_progress`, `claimed_by=11111111…` (я), больше **не в списке open** →
автоматический managed-dispatch её не подхватит. Сделано штатным `claim_task`
(API, не БД). `cancel_task` требует человека («only a person may cancel a task») —
если нужна окончательная отмена, это **Owner Action** (UI/человеческий токен).
Текущее состояние безопасно: открытого триггера нет. Конфигурация benchmark
сохранена (deployment/profile/runtime/assignment). Освобождение — `release_task`.

## 2. Причина отсутствия dispatch (CONFIRMED, не controller liveness)

Dispatch-offer SQL (`apps/server/src/managed_job_intents.rs:771 undispatched_tasks`)
требует **skill tag** из множества:
`coding`, `explore`, `propose`, `agent:<x>` (len>6) или `product-process-profile:<x>`:
```
WHERE task.status='open' AND ... AND EXISTS (SELECT 1 FROM unnest(task.skill_tags) tag
  WHERE lower(btrim(tag)) IN ('coding','explore','propose')
     OR (lower(btrim(tag)) LIKE 'agent:%' AND length>6)
     OR btrim(tag) LIKE 'product-process-profile:%')
AND (start_not_before IS NULL OR <= now()) AND NOT EXISTS (intent)
```
Моя задача имела **пустые `skill_tags`** → никогда не попадала в offer → intent не
создавался → Agent Run не создавался. Это **первый несостоявшийся переход**
(eligibility), а не отказ controller. Agent Run отсутствует — следствие, не причина.

Различие: это **не** отказ admission и **не** невозможность создать Job — до них не
дошло (нет intent). Controller мог быть жив; последний подтверждённый dispatch —
2026-12-04T16:14Z.

**Правильный триггер для будущего run:** задача должна нести `skill_tags:["coding"]`
(или `agent:bench-calib`), `status=open`, `start_not_before<=now`, без intent.

### Минимальная диагностика controller (владельцу, read-only)
Namespace `platform-dev` (`k8s/dev-stack/agent-controller.yaml`), Deployment
`agent-controller`, replicas 2, /healthz:
```
kubectl -n platform-dev get deploy agent-controller -o wide
kubectl -n platform-dev get pods -l app.kubernetes.io/name=agent-controller
kubectl -n platform-dev logs deploy/agent-controller --tail=200
kubectl -n platform-dev get configmap agent-controller-config -o yaml
```
Проверить env `APP_AGENT_CONTROLLER_ENABLED=true`, `APP_AGENT_CONTROLLER_MODE`
(managed), `APP_AGENT_CONTROLLER_RECONCILE_INTERVAL_SECS`, `APP_KAFKA_BROKERS`
(redpanda-internal.platform-dev.svc:19092), `APP_PLATFORM_BASE_URL`. Лидер-выборы —
через DB-аренды `managed_job_intent.lease_owner` (не k8s Lease), реплики
координируются по строкам. Не перезапускать контроллер без подтверждённой причины.

## 3. Статистика 30 исторических managed runs (showcase, profile v73)

| Исход | Кол-во | Классификация |
|---|---|---|
| completed_with_merge_request | 2 | успех (MR опубликован) |
| waiting_human (job_running) | 11 | риск-гейт («concrete change facts increased the minimum risk») — НЕ неудача агента; ждёт человека |
| failed: test_not_red | 9 | протокол evidence: 7 «evidence test X was green before the edit», 2 «write_test stage named no evidence test» |
| failed: managed recovery Job failed | 5 | ENVIRONMENT_FAILURE (infra/Job) |
| failed: needs_clarification | 1 | «Не удалось выразить доказательство задачи автоматическим тестом» (unclear_task) |
| cancelled: abandoned_created | 1 | lifecycle sweep (не исполнение) |
| cancelled: Gate B0.5 no Job | 1 | continuation без Job |
Итого: 15 failed / 2 completed / 11 waiting_human / 2 cancelled. Все — profile
`openai-compatible-coding-worker` (существующий, не benchmark). Негативные
тестовые сценарии как «неудача агента» не считаются; waiting_human — не провал,
а пауза на человека. Экстраполяция на все managed runs не делается.

## 4. Реальные случаи test_not_red (evidence)
- `test_not_red: the evidence test describe_reports_service_v2 was green before the
  edit, not red` (и `describe_reports_service`, `saturating_increment_caps`,
  `saturating_double_caps`, `absolute_value_of_negative`).
- `test_not_red: the write_test stage named no evidence test`.
Journal failed-run: реальные правки `src/lib.rs`, `Cargo.lock`; `cargo test --lib
describe_reports_service_v2`; model_response `origin=coding-edit`. То есть агент
работает и делает тест-ран, но evidence-тест оказывается зелёным до правки или не
назван.

## 5. Карта Write Test / Prove Red (по коду `acf2c34d`/`7610c7238`)

Стандартный процесс (`crates/agent-controller/src/lib.rs:530+`):
`locate(platform) → write_test(model, skill write_test) → prove_red(platform) →
plan(model) → edit(model) → verify(platform) → classify(platform)`.

Ответы на 15 вопросов:
1. **Инструкции перед Write Test:** стадия `write_test` с skill-набором `write_test`;
   задача/контекст; `write_test_round_notices` (default `[8,4,2]`) предупреждают о
   расходе раундов; лимит `max_model_rounds`.
2. **Как модель сообщает evidence test:** JSON `{"test":{"package":"…","name":"…"}}`;
   либо `{"test":null,"reason":"…"}` если доказательство не автотест.
3. **Извлечение:** `parse_evidence_naming` берёт подстроку от первого `{` до
   последнего `}`, парсит её; поля `package`/`name` валидируются как plain-test-id.
4. **Существование теста:** `plain_test_identifier` — непустой, ≤200, без ведущего
   `-`, только `[A-Za-z0-9_:.-]` (пробелы запрещены). Плюс (path A) платформа
   сама листит тесты до/после и берёт **новые** (`new_names`).
5. **Фактическое выполнение:** evidence-команда (default
   `cargo test -p {package} {name} -- --exact`) запускается; вердикт по libtest.
6. **Ноль найденных тестов:** libtest `test result:` с `ran()==0` → `NoTests` —
   **не** red и **не** green (фильтр ничего не нашёл → недостаточно доказательств).
7. **Red vs compile_error vs infra:** `evidence_verdict` — сначала libtest-tally
   (failed>0&exit≠0 → Red; ran>0&failed=0&exit=0 → Green; ran==0 → NoTests);
   иначе при exit≠0 и маркерах компиляции (`error[E`, `could not compile`,
   `error: aborting`, `error TS`, `failed to run custom build command`,
   `failed to select a version`, `no matching package`) → CompileError; иначе Unproven.
8. **Состояние до правки:** `prove_red` гоняет evidence-тест **до** edit; требуется
   Red. Green до правки → `test_not_red`.
9. **Существующий красный тест:** path A ищет **новые** тесты (added no test →
   `test_not_red`); path B — по имени; допускается названный тест (в т.ч. ранее
   существовавший), если он реально Red до правки.
10. **Преждевременный фикс:** если модель уже исправила реализацию в write_test,
    тест зелёный → `test_not_red` (red→green инвариант не обходится).
11. **Already-green:** отклоняется (`test_not_red`), как и «no_new_test».
12. **Диагностика модели при test_not_red:** `reply_tail` (последний ответ модели),
    `reason`, `handoff.files`; на **следующей** попытке — `lesson.rs` с явной
    инструкцией («Write a test that checks what the task asks for and must fail on
    the current code; name it exactly»).
13. **Может ли исправить в пределах стадии:** внутри write_test — да (раунды,
    compiler-feedback boundary, round notices). После prove_red вердикт фиксирован;
    исправление — новой попыткой.
14. **Восстанавливаемые/терминальные:** `compile_error` — есть repair
    (`request_test_compile_repair`) и lesson; `test_not_red`/`stuck` — lesson на
    следующую попытку; при `max_attempts` исчерпании — терминально. `unclear_task`
    — терминально (задача не автотест).
15. **Лимиты исправлений:** `max_model_rounds` (32), `max_tool_calls` (256),
    `max_attempts` (benchmark профиль = 1), `deadline_seconds` (1800).

## 6. Причины отказов (evidence + уверенность)

- **«write_test named no evidence test»** (2) — модель не выдала валидный
  `{"test":{package,name}}` (проза/невалидное имя с пробелом/`{"test":null}` без
  reason). Классификация: **MODEL_CAPABILITY / instruction**; уверенность
  **PROBABLE** (по summary+parse-строгости; журнал write_test-ответа не сохранён в
  доступных 40 записях).
- **«evidence test … was green before the edit»** (7) — модель назвала/добавила
  тест, который проходит до правки (не проверяет недостающее поведение, либо уже
  исправлено, либо чужой зелёный тест). Классификация: **MODEL_CAPABILITY /
  TASK_DEFINITION**; PROBABLE/CONFIRMED (summary прямо это утверждает).
- **«managed recovery Job failed»** (5) — **ENVIRONMENT_FAILURE** (Job/recovery),
  CONFIRMED по outcome.
- **needs_clarification** (1) — **TASK_DEFINITION** (задача не выражается
  автотестом, `unclear_task`), CONFIRMED.
- **waiting_human** (11) — не отказ: риск-гейт, ждёт человека (OWNER/risk), CONFIRMED.
Не приписывать все отказы слабости модели: часть — среда (5), часть — пауза на
человека (11), часть — постановка (1). Red→green harness **корректно отклоняет**
некачественный result; это не дефект, а инвариант.

## 7. Пригодность T1 fixture (showcase session-auth)

- Baseline `src/auth/session.rs::is_valid(_exp,_now) -> true` нарушает REQ-AUTH-001
  (истёкшая сессия должна отклоняться) → **воспроизводимый red по инспекции**:
  тест `assert!(!is_valid(1000, 2000))` на baseline падает (`!true==false`).
- **Независимый acceptance oracle** = `.platform/verify.yaml`
  (`run-oracle.sh src/auth/session.rs`, image `localhost:5000/eap/showcase-validator@sha256:b07d31a0…`),
  отделён от evidence-теста harness. Требует образ валидатора в кластере — не
  проверено (dispatch недоступен).
- **Evidence test harness** — отдельная сущность: модель должна добавить **новый**
  тест (path A) или назвать (path B), Red до правки.
- Проверка команд: `cargo test -p agent-showcase <name> -- --exact` (crate
  `agent-showcase`, lib). Фактическое число тестов: на baseline нет исполняемых
  тестов, кроме `tests/session_test.sh` (grep, не cargo) → evidence-тест должен
  добавлять реальный `#[test]`.
- **T1 пригоден** для штатного Write Test/Prove Red без спец-подсказок: простая
  boolean-функция даёт чёткий red→green. Риск — тот же, что в истории: модель
  должна выдать валидное имя и красный тест. **D2 сохраняется** для следующего
  уровня (изменение нескольких файлов/компиляция).

## 8. Диагностический профиль vs штатный

T1 = **Managed Coding without Advisor**. Отличия benchmark-профиля
`bench-calib-coding` от штатного `openai-compatible-coding-worker`:
`advisor_deployment: null` (у штатного `deepseek-v4-pro`), `max_attempts: 1`
(у штатного 3), `max_model_rounds 32` (совпадает), `max_tool_calls 256`
(у штатного 256), `deadline 1800` (совпадает), image `mwa-loc`
(у штатного `mwa-bea9549cf`). **Не эквивалентен** штатному (advisor off, 1 attempt,
другой образ) — это отдельное условие эксперимента, не «штатный профиль».
Существующие профили не менялись. Модель/Context Fabric/system prompt одновременно
не меняются.

## 9. Token budget: гарантии и ограничения (важно — строгий stop-loss НЕ доказан)

Механизм (`crates/model-core`): бюджет — per-**deployment** token window
(`token_limit` + `token_window_seconds`); admission резервирует
`estimated_input + max_output_tokens` на окно. Настройки benchmark deployment:
`token_limit=1 000 000`, `token_window_seconds=3600`, `max_output_tokens=16000`,
`max_model_rounds=32`, `max_tool_calls=256`, `max_attempts=1`, `deadline=1800`.

Установлено:
- **Через reservation проходят** все model-вызовы run'а (coding-edit, plan,
  write_test, advisor — но advisor off, значит advisor-вызовов нет).
- **Retries:** при `max_attempts=1` авто-ретраев нет; но внутри одной attempt —
  до 32 раундов, каждый резервирует.
- **Доп. вызовы:** verify модели (verify_model_deployment) — отдельный вызов, уже
  потратил 303 in + 37 out; входит в пакет, не в окно run'а.
- **Макс. input на запрос:** явного cap нет (`input_budget:null`); ограничен
  контекст-окном модели; резерв = оценка input.
- **Гарантия output cap:** verify предупредил — «поддержка output cap провайдером
  не подтверждена»; `max_tokens=16000` отправляется, но провайдер может не
  соблюсти точно.
- **Выход за окно quota:** резерв считается по оценке; при settlement заменяется
  фактическим usage. Если фактический input > оценки (или провайдер превысил
  output cap), окно может кратковременно быть превышено до пересчёта. Значит
  **жёсткий совокупный stop-loss на 1M не доказан**; возможен перерасход.
- **Макс. неопределённость:** на раунд — (факт. input − оценка) + (факт. output −
  16000 при игнорировании cap); за 32 раунда суммируется; сверху — нет явного
  потолка input. Пакетный остаток 71 081 514 токенов — общий предел.

**Вывод:** строгий token stop-loss технически **не доказан**; остаточный риск —
перерасход сверх 1M в пределах пакета. Способы ограничения: (а) принять риск и
запустить ровно один run + немедленная остановка (нельзя строго гарантировать
сумму); (б) дополнительно поставить deployment `max_output_tokens` меньше и
`token_limit` с запасом, но провайдерский output cap не подтверждён; (в) снизить
`max_model_rounds` для T1 (простая задача) — меньше вызовов и меньше оценок.
**Не запускать эксперимент автоматически до решения по остаточному риску.**

## 10. Минимальное действие для первого диагностического запуска
1. Решение владельца по остаточному риску token budget (§9) — принять 1M как
   «мягкий» предел + один run, либо снизить `max_model_rounds`/output cap.
2. Создать dispatch-eligibility задачу: `skill_tags:["coding"]` (или
   `agent:bench-calib`), `status=open`, `start_not_before<=now`, без intent.
3. Освободить/использовать паузированную задачу `e5a11858` — добавить skill tag и
   `release_task` (или создать новую с тегом), затем дождаться dispatch.
4. После dispatch — capture-during-run + независимый acceptance (oracle +
   reviewer cargo test), один run, stop.

## 11. T1 run — фактический результат (2026-12-05)

- Task `ec66b201-f590-4a7c-9f0f-bb2fcced57af` (showcase), run
  `2df0fb10-77c9-43a9-bea1-a1628a333283`, attempt 1.
- Dispatch latency: created 17:34:14Z → dispatched 17:34:18Z (~4 s) → run started
  17:34:21Z.
- **Отклонение конфигурации (важно):** dispatch выбрал **`openai-compatible-coding-worker`
  v73** и deployment **`deepseek-v4-flash` v11 (`token_limit:null`, без cap)**,
  **advisor ON** — НЕ утверждённый benchmark-профиль `bench-calib-coding`
  (advisor off, `bench-calib-deepseek-v4-flash` 1M). Причина: запущенный controller
  ещё не видел только что созданные catalog-сущности (feed не синхронизирован) →
  bench runtime исключён, выбран существующий v73. Итог: эксперимент шёл НЕ в
  утверждённой конфигурации.
- **Стадии:** checkout → write_test → prove_red → plan → edit → verify (rank 2,
  tiers 2) → classify finished. Journal: 16 model responses, 18 tool calls,
  1 advisor call.
- **Изменённые файлы:** `src/auth/session.rs` (+ `Cargo.lock`).
- **Финальный `is_valid` (из checkpoint `8491ab61…`):**
  `pub fn is_valid(expires_at_epoch, now_epoch) -> bool { expires_at_epoch >= now_epoch }`
  + evidence test `rejects_expired_session` (`assert!(!is_valid(100,200))`).
  То есть red→green workflow **сработал** (baseline red → fixed green).
- **Независимый acceptance (reviewer, локально, не пушился):** baseline RED
  воспроизведён (`expired_session_is_rejected` FAILED, `current_session_is_accepted`
  ok); на финальной реализации агента — **2 passed, 0 failed (GREEN)**.
- **Конец:** `waiting_human`, summary «concrete change facts increased the minimum
  risk; human decision required», risk_class MEDIUM — риск-гейт на auth-изменение
  (архитектура ARCH-SESSION-AUTH: `src/auth/**`). Это **корректный** human-гейт,
  не провал. Не обходился.
- **Расход:** 16 model calls + 1 advisor call + 18 tool calls; tokens usage не
  зарегистрирован (run не терминальный) — зафиксировать при завершении. Cap
  отсутствовал (v73) — но объём мал; перерасхода сверх 1M не наблюдалось.
- **Engineering Outcome: PASS** (независимая проверка зелёная; реализация верна).
  **Diagnostic Outcome: FAIL по конфигурации** (шёл v73+advisor, не bench T1);
  функционально managed coding сработал.

## 12. Дополнительные findings (без реализации)

- **F5 — Task Eligibility Discoverability:** dispatch требует skill tag
  (`coding`/`explore`/`propose`/`agent:*`); агент/владелец не видят, почему
  созданная задача не eligible. Наблюдение, не реализовывать.
- **F6 — Stage-local Error Recovery:** возможность локально исправить неверный
  evidence test в пределах одной attempt повысила бы результативность без
  ослабления red→green. Гипотеза для отдельного сравнения.
- **F7 — Human Risk Gate Effectiveness:** 11 исторических waiting_human и этот T1 —
  риск-гейт на auth/крупные изменения; не ошибка, не ослаблять human approvals.
- **F8 — Recovery Job Reliability:** 5 исторических «managed recovery Job failed» —
  отдельное направление анализа.
- **F9 — Catalog feed propagation for managed dispatch (новое, CONFIRMED):**
  только что созданные catalog-сущности (deployment/profile/runtime/assignment) не
  видны работающему controller до синхронизации feed/рестарта; dispatch берёт
  существующий профиль. Это причина отклонения T1 от утверждённой конфигурации.
  Для корректного bench-run нужно дождаться обновления feed (или подтверждения
  владельцем) и проверить, что dispatch выбрал `bench-calib-coding`, ДО запуска.

## 13. T1-Observed — классификация, advisor, F9a/F9b, safety

Run `2df0fb10…` классифицирован как **T1-Observed** (Managed Coding, штатный
profile v73, Advisor ON) — НЕ утверждённый T1 without Advisor.
Engineering PASS (независимый acceptance зелёный), Planned-T1 Configuration FAIL,
Diagnostic PARTIAL.

### Advisor (факт из journal)
- Стадия `advisor-write_test`, модель `deepseek-v4-pro-0813`.
- Запрос: system «advise a weaker coding model … at most 12 lines … do not write
  the whole solution»; user — «Which test should prove this task, file/package,
  behaviour, command». estimated_input 219 (873 bytes), tools пусты.
- Ответ: «Put a unit test in `src/auth/session.rs` under `#[cfg(test)] mod tests` …
  assert a session whose expiration before now is rejected … `cargo test auth::session`».
- Usage: prompt 152 + completion 79 = **231 tokens**, credit 0.06.
- Связь: advisor предшествовал write_test и его совет **совпал** с реализованным
  `rejects_expired_session`. Это ассоциация, не доказательство причинности. На
  исторических test_not_red (тоже v73+advisor) advisor не спас — там задачи/тесты
  были мутнее. Конфигурацию advisor не менял.

### F9a — Catalog Feed Propagation
- Серверный каталог содержит bench-сущности: deployment v2 (enabled, 1M),
  profile v1 (ready), runtime v1, assignment v1 — созданы 17:23:14–18Z; dispatch
  был 17:34:18Z (~11 мин позже). Image `mwa-loc` v5 verified 2026-11-28, roles
  `coding/explore/propose`, stack_tags включают `rust` — валиден.
- **CONFIRMED:** на стороне сервера конфигурация валидна и существует до dispatch.
- **PROBABLE (механизм):** работающий controller использовал кэш feed (ETag/poll)
  либо снапшот, не содержавший bench runtime → runtime исключён, выбран v73.
  **Не доказано** без selection_explanation/логов controller. **Не считать рестарт
  обязательным**; нужно проверить интервал/успешность catalog fetch и
  selection_explanation в `managed_job_intent`.
- Gap: причина исключения bench runtime не экспонируется через MCP.

### F9b — Execution Configuration Mismatch
Существующие механизмы:
- **Явный выбор runtime:** НЕТ отдельного pin runtime. Есть тег
  `product-process-profile:<id>` (пин профиля+версии) и `agent:<name>` (требуемая
  capability). Ни один не пиннит **deployment**.
- **Пин deployment/profile версий:** run сохраняет `profile_id/version`,
  `deployment_id/version` ПОСЛЕ выбора; предварительно утверждённой конфигурации нет.
- **Фиксация execution configuration:** хранится в run, но не сверяется с
  ожидаемой/утверждённой.
- **Preflight до первого model call:** НЕТ проверки, что выбранный deployment =
  утверждённый.
- **Блокировка fallback:** НЕТ — при недоступности предпочтительного runtime
  dispatch молча падает на другой профиль (наблюдено: bench→v73).
→ Предложение (не реализовывать): **Execution Configuration Pinning & Dispatch
  Preflight** — закрепить ожидаемые profile/deployment/advisor/limits, проверять
  effective config до первого model call, блокировать fallback при несоответствии
  лимитам бюджета/attempts/security.

### Safety (benchmark env)
- `e5a11858` — `in_progress`, claimed мной, в open-список не входит; durable claim,
  при lifecycle recovery не станет eligible (status≠open).
- `ec66b201` — `in_progress`, run `2df0fb10` `waiting_human`; intent job_created;
  доп. attempts нет (attempt 1); новых eligible tasks не создавал.
- Выделенные bench deployment/profile/runtime/assignment сохранены. БД/RBAC/controller
  не трогал.

### Risk-gate decision package (для владельца; approval НЕ выполнял)
- Diff: `src/auth/session.rs` stub→`is_valid = expires_at_epoch >= now_epoch` +
  `#[cfg(test)] mod tests { rejects_expired_session }`; `Cargo.lock` добавлен
  (в репозитории не было lock-файла; `cargo` создал его при сборке/тесте).
- REQ-AUTH-001: соответствует («reject when expiration earlier than now»).
- Равенство `expires_at == now`: `>=` → сессия валидна (равенство не «раньше» →
  не отклоняется) — корректно.
- Evidence RED/GREEN: baseline RED воспроизведён reviewer-тестом; финал GREEN (2/2).
- Oracle `.platform/verify.yaml` не входил в изменённые файлы (только session.rs +
  Cargo.lock) — не изменялся агентом.
- risk_class MEDIUM: изменение auth-пути (`ARCH-SESSION-AUTH`, `src/auth/**`)
  повысило минимальный риск → human decision.
- После approval: run продолжит verify/completion в рамках текущей attempt (attempt 1);
  новые attempts не создаются автоматически сверх profile; возможны дополнительные
  model/advisor вызовы в пределах deadline 1800с / rounds 32 / tools 256; deployment
  v73 `token_limit:null` → **жёсткого token cap нет**, остаток пакета 71 081 514.

## 14. Risk policy & human approval review (run 2df0fb10)

### Факты run
- Policy evaluations (timeline): `prove_task_evidence` verdict **allow** MEDIUM
  (17:34:24); `propose_file_change` verdict **escalate**, risk **HIGH**, reason
  «concrete change facts increased the minimum risk» (17:35:00, eval `6360b9af…`).
- `human_decision`: action `propose_file_change`, verdict allow, by
  `11111111…` (human), at **17:36:14** → **approval владельца ЗАФИКСИРОВАН**.
- Baseline run `risk_class` = MEDIUM (policy_decision 788284a6); action eval raised HIGH.

### Почему кнопка активна и run не продолжился
- **Approval записан** (human_decision). Оценка `agent_run_policy_evaluation` неизменяема,
  её `verdict` остаётся `escalate`; approval — отдельная строка `agent_run_policy_approval`.
- **Frontend defect (CONFIRMED, текущий код):** `web/src/pages/AgentActivityPage.tsx:546-548,791`
  `blockingPolicy` выбирается по `verdict ∈ {human_gate,escalate}` и **не проверяет
  наличие approval** → кнопка и панель остаются. `handleApproved` перезагружает данные,
  но verdict тот же → кнопка активна. (Repo-wide `RepoApprovalsPage` использует
  `GET …/policy-evaluations/pending`, который approval **исключает** — поэтому там корректно.)
- **Continuation/lifecycle:** approval разблокирует **следующий вызов того же действия**
  (тот же `facts_hash`) через `approved_by_for_run` (lineage). Он **не перезапускает**
  worker: Job уже завершился (`worker_failed`, diagnostics seq 9), повторного вызова нет,
  а controller **не возобновляет** `waiting_human` автоматически (sweep только чистит;
  нужен явный checkpoint continuation/resume). → run остаётся waiting_human.
- Server-side REQ-AEP-003 выполнен: pending исключает одобренные, approve идемпотентен
  (`ON CONFLICT DO NOTHING`), human-only. Дефект — в отображении run-страницы и в
  отсутствии auto-continuation, это **разные** дефекты.

### Правила риска (crates/metadata/src/risk_policy.rs)
- Факты: repository_count, file_count, sensitive_path_count, changes_security,
  changes_infrastructure, changes_public_api, changes_shared_dependency,
  protected_branch, required_check_count(+contexts), contains_deletion, contains_binary,
  changes_permission_mode.
- HIGH (жёстко в коде): sensitive path, **changes_security** (`auth`/`security`/`crypto`
  сегмент → `src/auth/session.rs`), infrastructure (`k8s/`,`terraform/`…), public API
  (`openapi`,`api/`,`routes/`), **changes_shared_dependency** (`Cargo.lock`,`Cargo.toml`,
  `package*.json`, `go.mod`… → `Cargo.lock`), protected_branch, deletion, binary,
  permission-mode.
- MEDIUM: multi-repo, >20 files, required checks. LOW: иначе.
- `allow = !high`; HIGH → human_gate. **Сработали:** `changes_security` (src/auth/**) и
  `changes_shared_dependency` (Cargo.lock) → HIGH → escalate.
- **Конфигурируемо:** allowlist путей LOW/MEDIUM (`agent_run_path_policy`, repo→org→
  deployment, REQ-AEP-002); action budget (`agent_run_action_budget_override` low/medium/
  high); branch protection rules. **Не конфигурируемо (код):** сам набор HIGH-фактов и
  пороги; нельзя разрешить auth/Cargo.lock без изменения кода; нет политики автономии
  по классу риска.

### Архитектура (A/B/C/D)
- Мелко: разделить **risk classification** (что изменилось), **authorization**
  (что агенту разрешено), **human approval policy** (когда нужен человек), **merge
  policy** (что требует review/merge).
- Направление: агент в утверждённом scope пишет в изолированную ветку, проходит
  обязательные проверки, публикует commit, открывает Draft MR; HIGH отражается в
  требованиях к **review/merge**, а не блокирует каждую запись в изолированной ветке;
  production, секреты, protected branches, расширение полномочий остаются защищёнными.
- **Пересечение:** active change `agent-run-action-scoped-protection` (REQ-AEP-010/011)
  уже переносит `protected_branch` на действие — не дублировать. Но security/dependency/
  infra HIGH он не трогает. Нужен **новый** proposal про настраиваемую автономию
  (условно `agent-autonomy-policy`), ссылаясь на agent-run-action-scoped-protection и
  `repo-scoped-agent-path-policy`. Не реализовывать до Owner Design Review.

### Настройка автономности (наследование Deployment→Org→Repo→Task)
Минимальная ещё не существует. Обсуждаемые пресеты (не реализовывать): Strict Control;
Standard Engineering Autonomy; Isolated Benchmark; Custom Policy. Эскалация по классу
риска → требуемое действие (подтверждение перед записью/commit/push/MR/merge). Нижестоящий
уровень не может ослабить обязательные вышестоящие ограничения (org→repo).

### UX замечания (по скриншоту + коду)
- managed run как «Demo User / Человек» — subject `11111111…` + token_kind human
  (причина: run принадлежит human-токену, который "запустил" managed run) — UX/идентичность.
- причина остановки — только summary string; не показаны сработавшие правила
  (`reasons`: security change, shared dependency) и risk facts.
- нет diff/сводки изменённых путей в панели решения (paths есть только как requested_paths).
- не показано, какое действие разрешает approval и последствия.
- нет видимого подтверждения сохранения решения (approval записан, но панель не меняется).
- уже одобренная оценка остаётся «ожидающей» (frontend defect).
- `worker_failed` диагностика видна при `waiting_human` — сбивает.
- расход не показан (usage_receipts есть — advisor 231; run in/out null до терминала).
- «отклонения решения» нет как отдельного понятия (только approve).
- ожидаемое: панель показывает точное действие, правила+facts, diff/пути, red/green,
  кнопку с явным результатом (approved → «решение сохранено» + «продолжить»), причину
  невозможности continuation.

### Acceptance criteria (черновик, из задания)
AC-01…AC-15 (см. раздел 8 задания) — принять как основу; различать display defect
(AC-03/04/05/06), lifecycle (AC-08/09/10), autonomy policy (AC-11/12/13/14), invariants (AC-15).

### Пересечения
`agent-run-action-scoped-protection` (per-action protected_branch), `repo-scoped-agent-path-policy`
(path allowlist), `agent-native-sdd` (risk facts), `managed-agent-operability`.
