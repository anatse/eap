# Live continuity worker

Минимальный проверочный образ для сквозного теста managed-agent-execution.
Контейнер не имитирует модель: его единственное действие — сообщить платформе
terminal outcome через одноразовый Agent Run token из immutable Secret.

Worker поддерживает demo-сервер по `http://` и `https://`: plain HTTP идёт
через bash `/dev/tcp`, TLS — через `openssl s_client`.

Для запуска controller и двух его реплик в Kubernetes/containerd-кластере:

```console
export APP_AGENT_CONTROLLER_TOKEN='<PAT с правом create/claim/transition>'
sh ./scripts/run-agent-controller-k8s.sh up
```

Скрипт собирает controller и worker без pull, импортирует образы в `k8s.io`,
вычисляет фактический digest worker-образа, создаёт profile ConfigMap и token
Secret, применяет RBAC/Deployment и ждёт двух реплик. Worker получает token
только через immutable namespaced Secret; Docker socket и общий checkout не
монтируются.

Остановить только controller workload:

```console
sh ./scripts/run-agent-controller-k8s.sh down
```
