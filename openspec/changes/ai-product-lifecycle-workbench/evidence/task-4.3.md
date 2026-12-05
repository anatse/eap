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

## Живой controller dispatch после обновления dogfood

Для изоляции от активного execution задачи 5.1 создана отдельная временная read-only задача в текущем dogfood repository и operations-change `440f8f5b-8be2-4c7c-be00-1a8a6e17ac4d`. Тестовая задача `d39dac54-9652-499d-9e23-f8cde737aa75` была отменена после сбора доказательств. Её два выполнения не меняли файлы и не создавали коммиты или MR.

Серверный `/build-info` для этого прогона показывал SHA `bcf66a002238972fee563080161b5a05188be2e5` (сборка `2026-10-06T07:29:04Z`). После слияния и перезапуска контроллера обе реплики имели digest `sha256:04a5cfee9c95c607a7aedf133ef5cb2d9acf311f6afd240be65cfd66cf079a2e` и стартовали в `2026-10-06T07:36:54Z`.

Контроллер записал план dispatch для тестовой задачи и создал операцию через managed controller:
- `2026-10-06T07:50:35.156Z`: task dispatch plan, задача `d39dac54-9652-499d-9e23-f8cde737aa75`;
- Job `agent-managed-b55623ed-10b1-414b-8985-3f8da06d-b4bc1bc74f961e56`, Run `764fa320-150c-418b-99c5-a2a39ab82227`, operation key `managed:b55623ed-10b1-414b-8985-3f8da06df039:d39dac54-9652-499d-9e23-f8cde737aa75`;
- Job создана в `07:50:35Z`, завершилась в `07:50:38Z` с `succeeded=1`; Run завершён, профиль `openai-compatible-explore-worker@44`.

Первый ответ завершился `explore_ungrounded`: профиль не имел доступных инструментов и ответил после нуля источников. После повторного открытия задачи контроллер запустил **новую попытку**, а не повторно доставил тот же ключ:
- `2026-10-06T07:56:21.647Z`: новый dispatch plan;
- Job `agent-managed-b55623ed-10b1-414b-8985-3f8da06d-6bbdf2b9a4380857`, Run `c7fc5857-ac17-45a4-9807-ccb7f9741a59`, operation key `managed:b55623ed-10b1-414b-8985-3f8da06df039:d39dac54-9652-499d-9e23-f8cde737aa75:attempt-2`;
- Job создана в `07:56:21Z`, завершилась в `07:56:24Z` с `succeeded=1`; Run завершён тем же профилем и с тем же ungrounded результатом.

Оба controller лога подтверждают, что durable intent был reconciled с Kubernetes Job; оба Kubernetes объекта содержат соответствующий Run ID и operation key. Read-only запрос к Kubernetes повторно подтвердил создание и успешное завершение обеих Job. Временная задача отменена после проверки.

Граница live-доказательства: это подтверждает настоящий dispatch и связь Job ↔ traced Run, но в live-прогоне не имитировались повторная доставка того же outbox-сообщения, потеря submit response или перезапуск контроллера между submit и reconciliation. Повтор операции с тем же ключом проверен focused red/green тестом `a_lost_submit_response_is_recovered_by_the_same_operation_key`; конкурентная резервация continuation проверена отдельным DB-тестом выше. Ungrounded результат временного Explore-профиля не считается доказательством качества ответа, coding execution или сквозной приёмки 5.1.
