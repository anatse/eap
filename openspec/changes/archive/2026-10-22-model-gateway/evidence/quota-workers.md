# 5.1 — квота через gateway и холодное продолжение

Срез 5.1 проверен 2026-10-19. Платформенная задача остаётся открытой до
пользовательского review/merge по обычному процессу.

Основа — коммит Claude `a6eb3dbc5c6518160ddbc5e3287e9b6a9c6a2b9e`:
два процесса worker, настоящий HTTP-роутер gateway, общий ledger в ephemeral
PostgreSQL и гонка ста запросов. Принятое изменение gateway различает неверный
grant и недоступную БД: последняя возвращает временный 503 вместо 401;
недоступный каталог возвращает 503 вместо ответа об отсутствии deployment.

## Что обнаружено прогоном

Первый сквозной прогон был красным в обоих сценариях:

- Из ста одновременных запросов десять дошли до провайдера, пять получили
  отказ квоты, 85 — временный 503. Произвольное ожидание минимум десяти
  ответов 429 делало тест зависимым от загруженности пула. Проверка усилена:
  все девяносто первоначально не допущенных ключей проверяются до освобождения
  десяти удерживаемых резервов; запросы с 503 повторяются с тем же ключом и
  должны получить 429, не отправляя дополнительный запрос провайдеру.
- Настоящий retry API вернул `not_retryable`: explore-worker сохранял checkpoint
  при бюджетном отказе, но не передавал терминальную классификацию run серверу.
  Дополненная проверка существующего теста
  `deployment_budget_refusal_checkpoints_explore_before_cold_resume` упала
  с сообщением `a durable budget checkpoint must be followed by a retryable terminal report`.
  После исправления ветки бюджетного отказа в `worker_explore.rs` тест зелёный:
  checkpoint предшествует `failed`, причина — `provider_unavailable`, источник —
  `deployment_budget`, время повторной попытки сохранено. Формат отчёта прежний.

## Проверяемый путь

Fixture связывает два run разных репозиториев с настоящими задачами и intent.
Два процесса `agent-worker` обращаются к одному deployment через настоящий
`model_gateway::router` на сокете. SSE-провайдер удерживает допущенный запрос;
проверяются общий резерв, отсутствие второго платного вызова и окончательный
usage в ledger. Значение резерва читается из ledger калибровочного вызова.

Продолжение проверяется через настоящий REST retry API и производственную
функцию reconciliation controller. Два клиента controller конкурируют за
одну continuation, затем выполняется повторный sweep. Kubernetes API —
стендовый обработчик в памяти, шаблоны Job и Secret — производственные.
Процесс продолжения получает env из созданного Job и grant из созданного
Secret; восстановление checkpoint проверяется по событию самого worker.
Ключ тестового провайдера проходит через настоящий SecretStore и Vault Transit.

## Текущий результат и незавершённые проверки

После всех мутаций: четыре gateway-теста прошли; оба сквозных сценария прошли
одним прогоном (`2 passed`, 288,04 с). Команда сквозного прогона:
`cargo test -p server --bin server model_gateway_quota_tests -- --nocapture --test-threads=1`.
В нагрузочном сценарии — десять ответов 200 и 90 отказов квоты, включая
85 повторов после временной недоступности БД. Пока проверялись повторы,
провайдер видел только десять удерживаемых запросов. После выдачи SSE все
десять записей ledger стали `known`, резерв освобождён.

### Красные мутации

| Изменён настоящий артефакт | Наблюдавшееся падение |
| --- | --- |
| `worker_explore.rs`: терминальный отчёт перенесён перед checkpoint | Проверка порядка вызовов: `the checkpoint must be durable before the run releases its grant` |
| Gateway: ошибка проверки grant при недоступной БД снова становится 401 | HTTP 401 вместо ожидаемого 503; остальные три теста группы прошли |
| Gateway: ошибка чтения каталога снова становится 404 | HTTP 404 вместо ожидаемого 503; остальные три теста группы прошли |
| Gateway admission: лимит заменён на `i64::MAX` | Увидены резервы на 957 токенов при лимите 870; проверка превышения упала |
| Сервер: в настоящем SQL списка due retry отключены время retry и пауза deployment | Controller создал один Job во время ожидания; ожидалось ноль |
| Controller: ID заранее выделенного run заменён на `null` в HTTP-запросе | Настоящий retry update вернул HTTP 500; сквозной тест упал |

Все шесть прогонов завершились падением нужного теста, без ошибок компиляции
и без истечения внешнего таймаута. Перед каждым изменением сохранены исходные
байты; после восстановления выполнен настоящий `cmp`. Процессы запускались
detached, каждый Cargo-прогон — в отдельной группе с таймаутом и групповым kill.
После восстановления сделан `touch`; затем пройдены зелёные gateway и сквозные
тесты. Результаты текущего прогона — `/tmp/mgw-s5-mut-20261019-v1`.

Воспроизводимый скрипт — `quota-mutations.py` рядом с этим протоколом. Запускать
в изолированной рабочей копии; каталог `--output` должен ещё не существовать:

```sh
python3 openspec/changes/archive/2026-10-22-model-gateway/evidence/quota-mutations.py \
  --target-dir "$PWD/target" --output /tmp/mgw-quota-red-green-new
```

## Итоговые проверки

- `cargo test -p model-gateway -- --test-threads=1`: 42 passed.
- `cargo test -p agent-controller --bin agent-controller`: 91 passed, 1 ignored.
- `cargo test -p agent-controller --bin agent-worker -- --test-threads=1`:
  259 passed, 3 failed, 1 ignored. Те же три падения воспроизведены на чистом
  master `a32e0dc6485929cf0cde2928a17e1c0da9940b84`: `a_coding_run_journals_the_trimmed_request_that_was_sent_and_its_tool_calls`,
  `old_read_only_outputs_are_masked_with_recoverable_pointers` и
  `the_tool_loop_keeps_every_request_within_the_history_budget`. Это известное
  красное вне среза; worker production-код не изменялся.
- Первый параллельный `cargo test -p agent-controller --bin agent-worker`
  завершился с семью падениями: эти три плюс
  `a_comment_instead_of_the_change_is_not_a_success`,
  `a_continuation_skips_the_finished_model_stages_and_still_verifies`,
  `a_declared_check_red_on_the_base_is_the_test_the_edit_must_turn_green` и
  `a_test_red_before_and_green_after_the_edit_verifies_the_attempt`. Последние
  четыре не повторились в последовательном прогоне; причина различия не
  установлена и остаётся известной нестабильностью вне среза.
- `cargo clippy -p model-gateway -p agent-controller --all-targets -- -D warnings`:
  чисто.
- `cargo clippy -p server --all-targets -- -D warnings`: не проходит на 13
  ошибках server binary и 60 ошибках тестов в неизменённых файлах
  `managed_job_intents.rs`, `model_catalog*.rs`, `oci_registry.rs` и
  `product_process_tests.rs`. Изменённые тестовые файлы gateway quota новых
  clippy-ошибок не добавили.
- `cargo run -p xtask -- lint-deps`, `cargo run -p xtask -- lint-truncated` и
  `cargo check --workspace --all-targets`: чисто.

Три известных worker-падения, server clippy и три ранее отмеченных красных
(`metadata` на общей БД, web/e2e `model_catalog.spec.ts`) перечисляются в MR
как дефекты вне задачи.

## Границы

«Без Job в ожидании» понимается по принятому решению 4 от 2026-10-07 в
`model-deployment-token-budget/design.md`: старый worker завершён, работающего
pod нет и новый Job не создаётся до допуска. Завершённый объект Job остаётся
до TTL, по умолчанию три дня; немедленное удаление не требуется.

Это изолированный прогон с настоящими процессами и БД, не живой Kubernetes run.
Не проверены работа контейнеров на стенде, реальное удаление объектов Job,
падение gateway посреди стрима и TLS. Живые shadow/enforce run с инструментами
относятся к 5.4; crash/retry — к 5.2.
