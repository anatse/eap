# 6.6: profile limits in worker loops

База проверки — merge `f603032f1da3ec0d40f37b0628f58e982fadfa0e` (в нём есть предыдущий fix `058b95d`). Контроллер передаёт `max_model_rounds` и `max_tool_calls` из выбранной версии профиля в Kubernetes и Jenkins Job; recovery заново разрешает ту же pinned profile. Defaults — 32 rounds и 256 tool calls; catalog validator ограничивает значения диапазонами 1–128 и 1–4096.

Focused red/green выполнил настоящий explore worker с loopback model transport. При искусственном ответе, бесконечно повторяющем один read-only tool call, базовая версия отправила 12 model POSTs за встроенный предел; после установки profile cap в 1 worker отправил 1 POST и остановился. Первый поиск прошёл, повторы были deduplicated. Это измерение числа POSTs в тесте, не токенов, денег или production экономии.

Проверки: `cargo check --locked -p agent-controller --bins` прошло; `profile_round_limit_caps_the_shared_loop`, `profile_loop_limits_are_deserialized_from_the_pinned_profile`, `a_job_gets_the_history_budget_of_its_deployment_and_none_without_one`, `pinned_round_limit_stops_before_an_extra_model_post` и `a_revision_that_the_platform_answers_updated_ends_the_run_as_completed` прошли. Код собирался в sparse checkout по базе указанного SHA.

Дополнительно: focused red/green на реальном explore worker доказывает остановку повторного identical read-only call: до исправления было 5 model POST, после — 3. В coding worker отдельный focused test отключал detection и краснел после трёх одинаковых чтений, когда цикл доходил до 4-го model turn; с detection цикл сохраняет checkpoint, публикует `no_progress` с fingerprint и останавливается после третьего чтения. Полный `worker::explore::tests::` прошёл: 82 теста; полный `agent-worker` suite — 256/256.

Для cumulative coding rounds ещё один red/green на реальном loop: без pre-POST checkpoint первый durable state появлялся после трёх запросов и уже содержал `stage_rounds_used=3`; после фикса каждый начатый запрос записывает счётчик в существующий process checkpoint до POST. Проверка при Git-enabled checkpoint использует тот же `create_checkpoint` и chain restore.

Дополнительно, proposal worker сохраняет fingerprint в существующем `propose-loop` checkpoint и останавливается после третьего одинакового read-only observation с `no_progress` diagnostic. Focused red отправил 20 model POST до общего round limit; green остановился после 3. Старые checkpoint читаются через default пустого fingerprint. Полный `agent-worker` suite после изменений: 257/257.

6.6 ещё не завершена. Раунд сохраняется перед coding POST, когда разрешён Git-enabled checkpoint; немедленное durable сохранение каждого coding read-only tool-call, cumulative chain token/cost admission, active-time budget across waits/retries и live run на точно пересобранном image digest ещё не доказаны. Usage/cost и токеновая экономия остаются unknown; POST counts — не token savings.
