# Dev-стенд MVP AI Programming

Этот файл фиксирует воспроизводимую конфигурацию текущего Dev-стенда для
других агентов. Архитектурные связи и допустимые deployment bindings находятся
в корневом `architecture.yaml`; этот runbook содержит команды и наблюдаемые
значения, которые могут измениться при переносе стенда.

## Назначение

Стенд нужен для вертикального среза `task → managed Job → OpenAI-compatible
model → MCP/Git → commit/MR`, включая cold recovery. Production topology из
этого файла не выводится.

## Фактически проверенная топология

- Kubernetes context: `fedora`.
- Kubernetes API: `https://192.168.1.89:8443`.
- Node: `fedora`, `containerd://2.3.5`, Kubernetes `v1.35.1`.
- Namespace: `platform-dev`.
- Controller: deployment `agent-controller`, две реплики.
- Worker: эфемерный Kubernetes Job, image digest берётся из versioned
  `agent-controller-profile-catalog`.
- Model endpoint: service `qwen-ollama.platform-dev.svc:11434`.
- Acceptance model: `qwen2.5-coder:1.5b-instruct`.
- Compatibility mode: `ollama-json-content`.
- Model credential: Kubernetes Secret
  `agent-worker-model-credentials`, только ссылка на него попадает в catalog;
  значение не записывается в Git, prompt, label или лог.

## Источники конфигурации

1. `architecture.yaml` — компоненты, связи, имя environment и deployment
   binding.
2. `k8s/dev-stack/agent-controller.yaml` — Kubernetes RBAC, ServiceAccount,
   replicas, probes и env wiring.
3. `scripts/run-agent-controller-k8s.sh` — сборка image, импорт в containerd,
   генерация versioned `DispatchCatalog`, создание ConfigMap/Secret и rollout.
4. `tasks/multiaagent_env/context-decisions.md` — почему выбран Qwen Coder и
   какие значения нельзя молча заменить.
5. Этот файл — операционный способ воспроизвести стенд, без секретных значений.

## Запуск

Перед запуском задать секреты только в окружении shell:

```sh
export APP_AGENT_CONTROLLER_TOKEN='...'
export APP_WORKER_REPOSITORY_URL='https://192.168.1.89:8080/unclaimed/enterprise-git-platform.git'
export APP_WORKER_MODEL_URL='http://192.168.1.89:11434/v1'
export APP_WORKER_MODEL_ID='qwen2.5-coder:1.5b-instruct'
export APP_WORKER_MODEL_TOOL_CALL_MODE='ollama-json-content'
export APP_WORKER_MODEL_API_KEY='local-ollama'
export APP_WORKER_CHECK_COMMAND='git diff --check'

scripts/run-agent-controller-k8s.sh up
```

Скрипт сам собирает controller/worker image, импортирует их в namespace
containerd и обновляет ConfigMap с `DispatchCatalog`. После изменения модели
или образа его нужно запускать повторно: простого изменения ConfigMap без
rollout недостаточно.

## Проверка стенда

```sh
kubectl config current-context
kubectl -n platform-dev get pods -l app.kubernetes.io/name=agent-controller
kubectl -n platform-dev get configmap agent-controller-profile-catalog \\
  -o jsonpath='{.data.profiles\\.json}' | jq .
kubectl -n platform-dev get jobs,pods -l app.kubernetes.io/name=managed-agent
```

Для acceptance нужно сохранять отдельный evidence-файл с task/run/checkpoint/
MR IDs и логом Job. Нельзя считать наличие Pod или terminal Agent Run
доказательством coding execution.

## Ограничения стенда

- Один Kubernetes node не доказывает отказоустойчивость узла.
- `platform-dev` — общий Dev-стенд; deployment lease и фактические версии
  должны быть видны в evidence конкретного прогона.
- Model tag и IP — наблюдаемые значения текущего стенда, а не универсальные
  production defaults.
