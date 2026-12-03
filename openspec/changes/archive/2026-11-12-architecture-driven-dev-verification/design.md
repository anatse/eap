# Dev-деплой и проверка — черновик

## V1 — где описывается действие деплоя (ратифицировано 2026-09-14: B)

Вариант A: произвольные URL/job в prompt или задаче. Гибко, но это обход
архитектуры и policy. Вариант B, принят: Environment с ролью Dev ссылается
на версионируемое deployment binding: adapter kind, integration/secret refs,
job/application ID, разрешённые параметры, status/log endpoints и правила
проверки. Git-backed описание импортируется с source SHA/last-good; секретов нет.

Нельзя считать любое окружение с именем `dev` разрешённым: роль и automation
policy явны. Существующие окружения без binding остаются читаемыми и не deployable.

## V2 — изменение конфигурации (ратифицировано 2026-09-14: A)

Вариант A, принят: агент меняет постоянную Git-backed config тем же traced workspace/MR путём,
что и код. Deployment input фиксирует точные commits всех code/config repos и
resolved content digests. Временные параметры запуска не заменяют постоянную
конфигурацию и ограничены schema binding. Если legacy-система поддерживает только
прямое изменение через API, оно проектируется отдельно как ограниченная операция,
а не становится скрытым штатным путём этого change.

Вариант B отклонён: агент напрямую изменяет постоянную конфигурацию shared Dev,
а платформа затем пытается синхронизировать её в Git. Этот порядок создаёт окно
drift и не гарантирует воспроизводимость проверенного стенда из репозиториев.

## V3 — координация общего Dev (ратифицировано 2026-09-14: B)

Вариант A: lock только до ответа Jenkins. Недостаточно: другой deploy изменит
стенд во время тестов. Вариант B, принят: environment verification lease
на интервал deploy → readiness → checks/log analysis → release/expiry cleanup.
Lease имеет epoch/fencing, очередь, holder change/run и deadline. Смерть агента
не освобождает стенд: continuity-controller сверяет job и фактическую версию.

Проверки принимаются только при совпадении фактических deployed versions/config
digests с deployment input. Если другой механизм изменил стенд, сессия становится
superseded/contaminated, её результаты не подтверждают MR.

## V4 — adapter и результат (ратифицировано 2026-09-14: B)

Вариант A отклонён: Jenkins-specific сущности и lifecycle внутри доменной модели
платформы. Он ускоряет первую интеграцию, но связывает Dev verification с одним
продуктом и потребует переделки для следующего инструмента.

Вариант B, принят: общий версионируемый `DeploymentAdapter` внешней операции:
trigger, idempotency key, external ID, status,
cancel capability, logs/metrics links, deployed versions и callbacks. Первый
реальный adapter — Jenkins. Jenkins остаётся источником подробного job state;
платформа сверяет его при потерянном callback и проецирует состояние.
Jenkins-specific поля остаются типизированными данными реализации адаптера;
общие потребители зависят только от contract и negotiated capabilities.

Check Runs связываются с SHA и deployment session. Требуемые contexts задаёт
политика Dev. Логи читаются через разрешённый адаптер/MCP observability с time
range, service/environment и correlation; модель получает ограниченный объём,
redaction и ссылки на исходные данные. Анализ агента помечен как inference.

## Жизненный цикл

resolve architecture → acquire lease → register operation → trigger Jenkins →
wait without agent environment → reconcile completion → verify actual deployment →
run tests/read logs → publish checks/evidence → release. Ошибка deploy не даёт
перейти к тестам; timeout и unknown видны отдельно. Cleanup не стирает evidence.

## Проверка

Реальный Jenkins dogfood: signed trigger, exact revisions, callback и status poll;
kill агента до/после trigger; два change на одном Dev; внешний drift; stale config;
forged callback; secret redaction; лог другого environment; lease expiry при живом
job. Reference adapter покрывает fault injection, но не называется Jenkins evidence.

V1-B, V2-A, V3-B и V4-B ратифицированы пользователем 2026-09-14.


## Принятая схема deployment binding

По решению пользователя от 2026-09-17 первый срез использует следующую YAML/API-модель
внутри элемента `environments[]`:

```yaml
deployment:
  adapter: jenkins
  integration_ref: dev-jenkins
  job: platform-dev-deploy
  secret_refs:
    - jenkins/platform-dev
  parameters:
    - name: image_tag
      type: string
      required: true
  status_endpoint: /job/platform-dev-deploy
  logs_endpoint: /job/platform-dev-deploy/console
  result_policy:
    required_checks:
      - ci/build
```

Все поля binding импортируются вместе с commit SHA исходного `architecture.yaml`.
Окружение без `deployment` остаётся читаемым, но не deployable. Секреты
хранятся только как ссылки; значения и произвольные URL из задачи агента не
становятся частью разрешённого действия. Параметры запуска ограничиваются
перечнем binding и типами, а фактические deployed versions будут добавлены
следующим срезом reconciliation.

## V5 — durable registry integration secrets (решение пользователя 2026-09-18: вариант 1)

Логические secret_refs из deployment binding не являются идентификаторами таблицы
секретов и не разрешаются по совпадению имени. Для каждого репозитория платформа
хранит durable registry `name → SecretId`: имя scoped к репозиторию, а значение
помещается и читается только через SecretStore.

Операция create/rotate принимает plaintext только от аутентифицированного caller
с write на репозиторий, сохраняет новый secret через SecretStore::put_secret, а
затем атомарно обновляет registry. При успешной ротации старый SecretId удаляется
из SecretStore; если запись registry не удалась, новый secret удаляется best effort.
API списка возвращает только имя, версию и временные метки — ни plaintext, ни
SecretId наружу не выдаются. Это выбранная ACL-граница: read нужен для перечня refs,
write — для create/rotate; разрешение значения доступно только внутреннему
deployment adapter после проверки `(repo_id, name)`.
