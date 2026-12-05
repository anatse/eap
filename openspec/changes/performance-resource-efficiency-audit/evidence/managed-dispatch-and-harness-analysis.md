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
