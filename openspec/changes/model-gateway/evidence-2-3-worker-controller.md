# Model Gateway 2.3, срез 2: worker и controller

Дата: 2026-10-16. База предложения:
`42a5b9460a45e46d5ff21665fb0e4b2eee71a3df`.
Задача остаётся открытой до пользовательского живого прогона.

## Что изменено

Controller читает `APP_MODEL_GATEWAY_URL`. Если настройка отсутствует или
пуста, сохраняется прямой путь к провайдеру без дополнительного чтения run.
Если адрес задан, controller читает закреплённые `gateway_mode` и
`deployment_catalog_entity_id` через существующий GET run. Для `shadow` и
`enforce` адрес worker становится `{gateway}/v1/deployments/{pinned-id}`, а
`AGENT_WORKER_MODEL_API_KEY` ссылается на тот же `Secret/token`, что и
`AGENT_WORKER_PLATFORM_TOKEN`. Advisor получает собственный deployment-путь
через gateway и тот же grant. Настройка применяется также при подготовке
recovery Job. Отсутствующая закреплённая identity при включённом режиме
блокирует подготовку вместо перехода к провайдеру.

Происхождение grant проверено по production-коду:
`apps/server/src/agent_runs.rs:846` вызывает
`auth::pat::create_agent_scoped_for_run(..., run.id)`;
`crates/auth/src/pat.rs:179` закрепляет `scope.agent_run_id`, затем PAT
записывается с этим полем. Controller сохраняет возвращённый grant в
`managed_run_secret` под ключом `token`. В Job значение grant не печатается:
используются Secret references. Ключи провайдера и advisor остаются в Secret
по прежним правилам; их отзыв относится к 4.1.

Worker посылает `X-Request-Key` и `X-Request-Origin` из той же пары переменных,
которая используется для admit, журнала и report. Заголовки добавляются ко
всем managed-вызовам, включая прямой путь и advisor. Формат admit/report и
ledger не менялся. Worker по-прежнему делает admit и report в обоих режимах;
рядом с admission оставлен TODO с номером 4.3 для будущего enforce cutover.
Новых env-переменных worker не получает.

Внутри затронутого worker исправлены две строки тестов по замечанию текущего
clippy: `chunks_exact(2)` заменён эквивалентным обходом `as_chunks::<2>().0`.
Метод `stream_chat_with_output_cap`, используемый только тестами, помечен
`cfg(test)`, как вызывающий его тестовый `stream_chat`.

## Что доказано

Тесты вынесены в `controller_gateway_tests.rs` и `worker_gateway_tests.rs`,
подключены к существующим тестовым модулям и переиспользуют их HTTP-stub и
хелперы. Тесты исполняют production-функции и настоящий шаблон Job.

- Controller получает закреплённый режим и UUID от настоящего HTTP-stub
  платформы. Для `shadow` и `enforce` шаблон содержит gateway URL с UUID run,
  а не текущий URL deployment, и одинаковые ссылки на grant для модели и
  платформы. Advisor имеет свой путь и grant reference. Без настройки URL и
  ссылка на ключ провайдера прежние, дополнительного GET run нет. Проверены
  отсутствие literal токена и лишних gateway env, сохранение ключей в Secret.
- Worker исполняет настоящий `managed_model_turn`. HTTP-stub модели
  захватывает путь, Authorization и оба заголовка. Путь gateway и Bearer grant
  проверены отдельно от прямого пути с Bearer ключом провайдера. Два разных
  origin и request key сопоставлены с захваченными admit и report; admit
  использует Basic с тем же grant. Для каждого запроса по одному admit/report.
- После мутаций и на актуальной базе оба новых теста прошли.

### Наблюдавшееся красное

Мутировался production-код, а не его копия:

| Мутация | Наблюдение |
| --- | --- |
| `X-Request-Key` отправляется под другим именем | заголовок отсутствует, ожидался ключ admit |
| заголовок несёт другой request key | `different-request-key` вместо ключа admit |
| заголовок несёт другой origin | `other-origin` вместо origin admit/report |
| HTTP Authorization содержит ключ провайдера | `Bearer PROVIDER-KEY` вместо `Bearer RUN-GRANT` |
| Job ссылается на ключ провайдера вместо grant | ссылка модели не совпадает со ссылкой платформы |
| controller не меняет адрес при заданной настройке | URL провайдера вместо gateway URL |
| controller меняет адрес без настройки | gateway URL вместо прямого URL |

Все семь прогонов: exit 101, `test result: FAILED` именно в новом worker или
controller тесте. Скрипт запускался detached; cargo-процесс имел отдельную
группу, таймаут 300 с с `killpg(SIGKILL)`. Исходники сохранены в бэкапы,
восстановлены, проверены `cmp` и затем `touch`. Для дополнительного прогона
на базовых исходниках также применены backup, `cmp` и `touch`.

### Гейты

- `cargo test -p agent-controller gateway_ -- --nocapture`: оба новых теста
  зелёные на базе предложения.
- `cargo clippy -p agent-controller -p agent-controller-core --all-targets -- -D warnings`:
  exit 0, без предупреждений.
- `cargo run -p xtask -- lint-deps`: exit 0, запрещённых рёбер нет.
- `cargo check --workspace --all-targets`: exit 0, с прежним `dead_code`
  в `apps/server/src/managed_job_intents.rs:993` (`reserve_retry_paused`).
  Workspace не объявляется свободным от предупреждений.
- `git diff --check`: успешно. Проверены diff stat, длины файлов и отсутствие
  вставленного обрезанного вывода; крупных неавторизованных удалений нет.

## Известное красное вне среза

Полный прогон пакета на первоначальной базе `9d9828ffd12c8df9970582259fbee689f4c13ead`:
controller — 90 passed; worker — 255 passed, 3 failed:

- `a_coding_run_journals_the_trimmed_request_that_was_sent_and_its_tool_calls`;
- `old_read_only_outputs_are_masked_with_recoverable_pointers`
  (`the recent complete turns remain whole`);
- `the_tool_loop_keeps_every_request_within_the_history_budget`
  (`assertion left == right failed`).

Все три падения воспроизведены отдельным прогоном исходных worker/controller
из того же master без правок среза. Не исправлялись как часть маршрутизации.
Первый прогон с унаследованным общим `CARGO_TARGET_DIR` давал дополнительные
падения fixture-тестов. При передаче target-dir внешнему cargo флагом, без
наследования его вложенными cargo, они исчезли; в итоговом полном прогоне
выше остаются три падения. Полный пакет не объявляется зелёным.

## Что не доказано

Живой run через gateway на стенде, аутентификация этим grant на настоящем
gateway, отсутствие двойного учёта в настоящей БД, rollout старого образа
worker и поведение recovery Job в кластере не прогонялись. На базе предложения
gateway ещё всегда делает admission и отказывает повторному ключу с 409:
этот worker/controller срез сам по себе не доказывает работающий shadow.
Согласованное поведение gateway — отдельная работа пользователя. Применение
и живой прогон остаются за пользователем; runtime не перезапускался.
