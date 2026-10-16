# Model Gateway в dev-stack

## Развернуть скриптом

`scripts/run-model-gateway-k8s.sh up` делает всё подряд так же, как
`scripts/run-agent-controller-k8s.sh` делает для контроллера: применяет миграции
(`scripts/migrate.sh`), собирает образ `localhost/enterprise-git-platform/model-gateway:dev`,
импортирует его в containerd узла (`ctr`), создаёт оба Secret (адреса БД и Vault берутся
с адреса узла, служебный токен создаётся один раз и при повторном запуске не меняется),
применяет манифест с локальным образом (`imagePullPolicy: Never`), перезапускает pod'ы и
ждёт готовности. Готовность означает, что `/readyz` отвечает, то есть БД достижима из pod'а.
Команды `down` и `status` убирают и показывают развёрнутое. Настройки и умолчания описаны
в начале скрипта. Тест скрипта на подставных командах: `scripts/test-run-model-gateway-k8s.sh`.

Контроллеру адрес передаётся переменной `APP_MODEL_GATEWAY_URL` при запуске
`scripts/run-agent-controller-k8s.sh` (она попадает в ConfigMap `agent-controller-config`,
ключ `model-gateway-url`); без неё Job'ы ходят к провайдеру напрямую, как раньше.

`model-gateway.yaml` задаёт две реплики, ClusterIP `model-gateway:8081`,
ServiceAccount без RBAC и без монтирования токена, ресурсы и HTTP-пробы.
`/readyz` выполняет `SELECT 1` с общим таймаутом 1 с, `/healthz` не зависит
от БД. Оба ответа пустые и не требуют аутентификации.

Перед применением пользователь подготавливает в `platform-dev` два Secret:

| Secret | Ключи |
| --- | --- |
| `model-gateway-runtime` | `database-url`, `vault-addr`, `vault-token`, `vault-key-name` |
| `model-gateway-control-plane` | `token` |

Значения не хранятся в Git и не включаются в образ. `token` должен быть
непустым случайным секретом. Единственный источник служебного токена для
серверного процесса и gateway — `model-gateway-control-plane`, ключ `token`.
При ротации пользователь обновляет значение и перезапускает оба потребителя:
переменные окружения уже работающих процессов сами не обновляются.

В gateway используется pod-сеть. Зависимости текущего dev-stack используют
hostNetwork и не имеют Service: loopback `127.0.0.1` из gateway к ним не ведёт.
Для этого одноузлового стенда в Secret нужны доступные из pod-сети адреса
узла: например, БД `postgres://…@10.254.254.1:6432/platform`, Vault
`http://10.254.254.1:8200`. Для HA-профиля пользователь задаёт адрес его
PgBouncer. Пароль БД, токен Vault и имя transit-ключа должны соответствовать
подготовленному стенду; применение gateway не создаёт БД или transit-ключ.

Образ собирается целью Dockerfile `runtime-model-gateway` и публикуется
`build_and_push.sh` с тегом `model-gateway`. При другом `IMAGE_REPOSITORY`
перед применением меняется `image`. Для воспроизводимого развёртывания
пользователь закрепляет опубликованный digest.

Манифеста сервера в `k8s/` нет. Сервер есть в `docker-compose.demo.yml` и
может запускаться отдельно от Kubernetes. В его окружение при запуске нужно
передать `APP_MODEL_GATEWAY_URL=http://model-gateway.platform-dev.svc:8081`
(только если процесс разрешает кластерный DNS и достигает ClusterIP) и
`APP_GATEWAY_SERVICE_TOKEN`, полученный из того же
`model-gateway-control-plane/token`. Для внешнего процесса адрес gateway
должен быть доступен из его сети; публикация ClusterIP наружу этим срезом
не настраивается. После подключения readiness gateway и диагностический
вызов сервера проверяет пользователь.

NetworkPolicy относится к задаче 4.6. Эти манифесты не доказывают работу
двух pod в кластере или TLS между сервером и gateway. Применение, живой
прогон и перезапуск общего runtime выполняет пользователь.
