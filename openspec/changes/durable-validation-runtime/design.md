# Design

## Статус

Направление работ разрешено пользователем «делай» 2026-10-09. Конкретные архитектурные решения D1–D5 предъявляются этим MR; до принятия proposal и adoption реализация нового контракта не начинается (agent-working-agreement, REQ-AWA-004 и порядок bootstrap). Данное предложение не объявляет capability реализованной.

## D1 — Один долговечный execution для всех интерфейсов

Выбор: PostgreSQL запись execution с UUID, repo, immutable SHA, subject, Agent Run trace, runner, resolved tasks/service profiles, idempotency key, стадией/статусом, временем запуска/deadline, именем/UID Kubernetes Job, ограниченными маскированными логами и terminal outcome. Внешний Job получает заранее вычисленное детерминированное имя и label execution ID. Запись и principal quota резервируются транзакционно до side effect; создающий Job dispatcher использует CAS lease.

Статусы: queued, preparing, running, cancelling, succeeded, failed, cancelled, timed_out. Стадии preparing: checkout и service_preflight; running: task ID. Terminal статусы неизменяемы. Потеря клиентского соединения не меняет execution.

Альтернатива: только detached tokio task и in-memory map проще, но не переживает server restart и не даёт долговечного ID/квоты. Отвергнута.

## D2 — Совместимый асинхронный MCP и REST

Добавить start/get/list/cancel validation execution (точные имена согласовать с принятым tool naming при реализации). Start требует repo-scoped Write и точный SHA/ref, выполняет существующие image/risk/task policy проверки, возвращает ID и URLs без ожидания компиляции. Idempotency ограничена repo+subject+key; тот же ключ с отличающимся manifest возвращает конфликт. Read/list/logs применяют те же repo/subject/Run grant ограничения, что запуск; чужие записи не раскрываются. Cancel разрешён владельцу execution либо repo Admin.

Существующие validate_proposed_change и run_required_acceptance используют тот же execution; outcome/check contexts/acceptance trace сохраняются. Они могут ожидать terminal как раньше, но клиентский timeout не уничтожает execution. Никаких автоматических повторных внешних запусков после timeout.

Первую queued/in_progress Check Run создавать при резервировании и обновлять по стадиям. Итоговые aggregate и per-task Check Runs сохранять существующим путём; failure rework создаётся только на настоящем terminal failure, а не на потере клиента.

Альтернатива: повысить один client timeout. Не устраняет остальные proxy/bridge пределы и не предоставляет UI/историю; оставить только как временную эксплуатационную меру.

## D3 — Тестовые сервисы — явная декларация и операторские профили

Выбор: optional services у репозиторной build task с именами профилей; parser запрещает неизвестные/дублирующиеся имена и конфликтующие профили. Репозиторий не задаёт произвольный privileged sidecar/image/hostNetwork/credential. Профили и pinned images задаёт оператор; default services пустой. Первый профиль postgres-vector использует disposable Postgres с vector/ltree и изолированным хранилищем внутри validation Pod. Адрес передаётся test task как TEST_PG_MAINTENANCE_URL. Права CREATE DATABASE ограничены этим disposable экземпляром; рабочая БД платформы не используется.

Для lifecycle сервиса использовать native restartable init sidecar (restartPolicy Always) при подтверждённой поддержке Kubernetes. Startup/readiness и deadline ограничены. Сервис запускается для выбранного набора задач, readiness/расширения проверяются до cargo compile. Sidecar завершается Kubernetes при terminal main container; обычный бесконечный контейнер сделал бы Job вечным. Совместимость с cluster/runtime/securityContext/volumes проверяется настоящим Job. Для runner Jenkins unsupported profile отказывается до side effect, пока аналогичный runtime не поддержан.

Fixture server также создаёт Kafka producer; после DB preflight проверить реальные publish операции выбранного теста. Если брокер необходим, объявить отдельный разрешённый disposable профиль; недоступность сервиса не выдавать за behavioral red. Не перенаправлять loopback на shared runtime.

Альтернатива: передать адрес рабочей БД и открыть egress. Проще, но предоставляет тестовому артефакту доступ к рабочим данным и не сохраняет изоляцию; отвергнута.

## D4 — Deadline, отмена и reconciliation

Оператор задаёт допустимый срок execution; resolved manifest фиксирует deadline. Kubernetes activeDeadlineSeconds и server reconciler согласуют terminal timed_out. Cancel переводит через CAS в cancelling, удаляет только Job с совпадающими execution ID/UID и завершает после подтверждения остановки. Reconciler после restart и периодически опрашивает только активные records, находит Job по детерминированному identity и не создаёт второй запуск при потерянном ответе create.

Terminal result и bounded diagnostics сохраняются до удаления Job. Отсутствующий Job у уже running execution после повторной сверки является infrastructure failure с объяснением; зависшая preparing lease может быть перехвачена и проверить наличие Job до create. Квота освобождается в транзакции terminal transition, а не из-за timeout клиента. Ресурсный deadline не превращать в test assertion failure.

Ephemeral clone credential scoped к одному repo; секреты/clone URL/DB credentials маскируются во всех логах и API. Reconciliation cleanup/revocation должны быть идемпотентны.

## D5 — UI и минимальное завершение

В репозитории показывать список validation executions, SHA/Run, стадию/текущую task, длительность, обновляемые ограниченные логи и результат. Доступ из Agent Activity и checks MR/commit; один и тот же ID во всех представлениях. После terminal/удаления Pod UI читает сохранённые данные. Cancel следует серверной проверке прав. Статусы client timeout и Job failure не смешиваются.

Первый завершённый slice — disposable PostgreSQL/preflight и доказательство реального теста 4.47; второй — долговечный backend/start/read; третий — cancel/recovery/UI и длинный end-to-end прогон. Все задачи связаны DAG. Не объявлять change завершённым без последних двух slices.

## Доказательства и остановка

Настоящий red до изменения механизма, затем green по тому же артефакту. Для timeouts тест использовать управляемую задержку и разрыв клиента; факт долгой работы дополнительно проверить запуском дольше 300 секунд. Restart recovery проверить на отдельном disposable экземпляре сервера; shared runtime не перезапускать агентом.

Change завершён только когда доступный через MCP/UI result сохраняется после client disconnect и удаления Pod, services cleanup/квота подтверждены, а 4.47 имеет behavioral red вместо инфраструктурного failure.


## D6 — Лог у проверки, ссылка на исполнение, обзор организации

Владелец решения — человек; развилка названа при постановке: (A) держать лог только на отдельной странице исполнений, (B) показывать его в панели проверок и вести ссылку проверки на исполнение. Выбрано B: читатель ищет результат там, где видит статус, а не ищет страницу.

Ссылка проверки называется `validation_target_url(repo_id, execution_id)` и ведёт на `/repos/{id}/validations?execution={id}`; коммит остаётся адресом проверки, у которой исполнения не было (`commit_target_url`). Страница исполнений читает `execution` из адреса и раскрывает этот прогон.

Панель проверок читает исполнение по `details_json.execution_id` и обновляет его, пока статус не terminal; лог, уже сохранённый в `details_json.logs` (`build-task/*`), остаётся прежним путём. Это не второй источник правды: оба пути показывают один и тот же сохранённый лог исполнения.

Обзор организации собирается на клиенте из уже авторизованных чтений: репозитории организации, затем executions каждого. Отдельного маршрута нет, поэтому обзор не расширяет доступ: он показывает ровно те исполнения, которые вызывающий может прочитать по репозиторию. Список репозитория остаётся путём из MR в прогон.

## D7 — Автозапуск при открытии MR

Если в репозитории включён `validation_autostart`, открытие MR внутри одного репозитория, включая Draft, ставит на проверку текущий коммит исходной ветки. REST и MCP уже публикуют `merge-request-opened`. Обработчик автозапуска принимает это событие и сохраняет общий ключ исполнения для событий открытия и push одной ветки на одном SHA. Запоздалый push старого SHA пропускается, чтобы не отменить актуальную проверку.
