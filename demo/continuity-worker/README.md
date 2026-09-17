# Live continuity worker

Минимальный проверочный образ для сквозного теста `agent-work-continuity` 2.2.
Он не имитирует модель и не подменяет production harness: единственное действие
контейнера — самостоятельно сообщить платформе terminal outcome через выданный
одноразовый Agent Run token. Тем самым успешный exit Job нельзя перепутать с
успешным результатом агента.

Образ собирается без сети из уже закреплённого Rust base image:

```console
podman build --pull=never -t localhost/egp-continuity-worker:live demo/continuity-worker
podman save --format oci-archive -o /tmp/egp-continuity-worker.oci localhost/egp-continuity-worker:live
sudo ctr -n k8s.io images import /tmp/egp-continuity-worker.oci
```

В controller задаются два разных адреса платформы: `APP_PLATFORM_BASE_URL` для
самого controller и `APP_AGENT_CONTROLLER_WORKER_PLATFORM_BASE_URL` — адрес,
доступный из Kubernetes Pod. Второй адрес попадает в Job как
`PLATFORM_BASE_URL`; credential остаётся только в namespaced immutable Secret.
