# Evidence задачи 4.3

## Объём и база

Изменение проведено поверх подтверждённого платформой `master` `a834be8f8bc8c29d8fcc591e01f9e5d0edb7b97c`. Основа реализации — принятое решение D11: контроллер владеет intent, Agent Run и восстановлением, а операция во внешней среде адресуется стабильным ключом; параллельный журнал dispatch не добавлялся.

## Изменение

Все пути создания управляемой Kubernetes-операции в контроллере — обычный intent, product-process intent, managed retry и checkpoint recovery — проходят через `AgentExecutionAdapter`. Путь retry сначала ищет операцию по прежнему ключу, наблюдает найденную Job и только при её отсутствии подаёт тот же ключ на submit. Резервация дочернего Run остаётся за существующим `prepare_managed_retry_run` с уникальностью `(intent_id, attempt)` и fencing через `expected_run_id`. Pause/cancel используют adapter lookup/observe/cancel; только очистка Kubernetes Secret остаётся инфраструктурной операцией.

При неопределённом ответе Kubernetes API на создание Job контроллер сохраняет Secret/grant. Удаление выполняется лишь после определённого отказа API, чтобы принятая, но не подтверждённая Job могла быть найдена по operation key и продолжила работу.

## Проверки

- `cargo test -p agent-controller --features controller --lib` — 65 тестов пройдены.
- `cargo clippy -p agent-controller --features controller --lib --tests --no-deps -- -D warnings` — пройден.
- Проверка конкуренции `two_controllers_reserving_one_parent_at_once_make_one_continuation` на базе данных — 1 тест пройден; два контроллера создают не более одного continuation Run.
- `git diff --check` — пройден.
- Тест `a_lost_submit_response_is_recovered_by_the_same_operation_key` сначала падал при отключённом lookup перед submit (повторно отправлялась вторая операция), затем прошёл с восстановленным lookup: число submit осталось равным одному.
- Тест `an_uncertain_job_submit_keeps_the_run_secret_for_operation_lookup` сначала падал при ошибочной классификации определённого 403 как неопределённого, затем прошёл с исправленной классификацией; 408, 409, 429 и 500 сохраняют Secret для reconciliation.

Полный `cargo test -p agent-controller` также запускался: библиотечные тесты прошли, но четыре теста бинаря `agent-worker` упали в его сценарном harness. Они не входят в зелёную проверку этой задачи. Общий `rustfmt --check` для `lib.rs` показывает уже существующее форматирование в тысячах строк этого файла; массовое форматирование не выполнялось.

## Граница доказательства

Код штатного Kubernetes dispatch и сериализация manifest проверяются существующим контроллером и его тестами; этот прогон не создавал live Agent Run и Kubernetes Job в общем runtime. Поэтому запись подтверждает обработку операции, red/green на потере ответа и единственность retry continuation, но не является сквозным Discovery/Delivery доказательством задачи 5.1. Такой прогон остаётся отдельным критерием 5.1.
