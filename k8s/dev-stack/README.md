# Dev stack on a real Kubernetes cluster (2026-08-16)

## Локальная single-node сеть без зависимости от Wi-Fi IP

На ноутбуке kubeadm control plane и kubelet не должны закрепляться за DHCP-
адресом Wi-Fi. Для этой одноузловой установки используется постоянный host-only
адрес `10.254.254.1/32` на `lo`: systemd поднимает его до kubelet, Kubernetes
регистрирует его как `InternalIP`, а API server/etcd и локальные kubeconfig
обращаются к API через стабильные локальные endpoints. Этот адрес не входит в
Pod CIDR (`10.244.0.0/16`), Service CIDR (`10.96.0.0/12`) или домашнюю Wi-Fi
подсеть.

Миграция создаёт резервную копию kubeadm manifests/kubeconfig в
`/var/lib/minikube/egp-network-migration-*` и проверенный snapshot etcd в
`/var/lib/minikube/etcd/`. Запускать из корня репозитория обычным пользователем:

```bash
bash scripts/migrate-local-k8s-stable-address.sh
```

Скрипт предназначен только для описанного здесь кластера `fedora` с etcd-
участником `fedora`, старым адресом `192.168.1.89` и CA SAN `127.0.0.1`.
Перед запуском на другом кластере сначала адаптируйте проверяемые значения;
скрипт откажется менять неизвестную конфигурацию. После миграции проверьте
доступность Pod→host и workloads, прежде чем удалять временный Wi-Fi alias.
Скрипт намеренно фиксирует `10.254.254.1`: это же значение установлено в
systemd-unit, поэтому адрес не исчезнет после перезагрузки. Для другого
кластера/адреса сначала вручную согласуйте unit, kubelet, API server, etcd,
сертификаты и маршруты; этот сценарий не является универсальным мигратором.
Для распознавания старой конфигурации поддерживаются `EGP_K8S_OLD_IP` и
`EGP_K8S_NODE_NAME`.

Real, applied manifests — not a design artifact like `k8s/kata-runtimeclass.yaml`/`k8s/ci-job-template.yaml` one level up. This directory reproduces `docker-compose.yml`'s own seven services as workloads on this host's single-node kubeadm/containerd cluster (Fedora node `fedora`, not a minikube VM); Kata can access the host's `/dev/kvm` directly. The `k8s/kata-runtimeclass.yaml` object can therefore be tested against a real Kata-isolated Pod.

**`hostNetwork: true` on every Pod here, deliberately** — `--driver=none` makes the k8s node *the same host* the dev stack already ran on via `podman-compose`, so binding each container directly into the host's own network namespace on the exact same ports (`5432`, `9092`, `8081`, `9000`, `8200`, `6432`, `5080`/`5081`) means every existing script, env var (`APP_OTLP_ENDPOINT=http://127.0.0.1:5081`), and test fixture in this repo keeps working unmodified — a real, honest dev-only convenience, never something a real multi-tenant cluster would do (a real deployment uses `Service`/`Ingress` objects instead, which this single-node dev stack has no need for).

**`postgres` is `pgvector/pgvector:pg17`, not plain `postgres:17`** — the same image swap Phase 7's own 7C entry-check survey already named as needed (`pg_available_extensions` confirmed `vector` wasn't installed on the plain image); doing it here, once, as part of this migration rather than as a separate later step.

**`persistent-volumes.yaml` is real, load-bearing, and must apply first — not a nice-to-have.** minikube's own default `standard` StorageClass backs PVs with hostPath directories under `/tmp/hostpath-provisioner/...`, and `/tmp` on this host is `tmpfs` — wiped on every reboot. Found live: a reboot mid-session silently reset `postgres`'s own data directory and outright crashed `redpanda` (its crash-report dir came back root-owned, permission denied). `persistent-volumes.yaml` defines four static PVs backed by `/var/lib/platform-dev-stack/` instead, each pinned to its own PVC via `claimRef` — **also load-bearing**: without it, the default binder matches purely on storageClassName/capacity/accessModes and will happily bind `postgres-data`'s own PVC to `minio-data-pv` (confirmed live, the first time this was applied without `claimRef`).

Apply order matters for `persistent-volumes.yaml` and `postgres` before `pgbouncer` (no `depends_on` equivalent in raw manifests — `pgbouncer` will crash-loop harmlessly until `postgres` is reachable, then recover, the same tolerance any real k8s workload needs to have anyway):

```bash
kubectl apply -f namespace.yaml
kubectl -n platform-dev create configmap keycloak-realm --from-file=realm-export.json=../../keycloak/realm-export.json
kubectl apply -f persistent-volumes.yaml
kubectl apply -f postgres.yaml -f redpanda.yaml -f keycloak.yaml -f minio.yaml -f vault.yaml -f openobserve.yaml
kubectl apply -f pgbouncer.yaml
kubectl -n platform-dev get pods -w   # wait for all Running
```

Then the same three steps `docker-compose.yml`'s own header already documents — `./scripts/migrate.sh`, `./scripts/init-minio-bucket.sh`, `./scripts/init-vault-transit.sh` — except the latter two exec into the running *podman* container by name, which doesn't exist here; run their real, equivalent commands via `kubectl exec` instead (`mc alias set`/`mc mb` against the `minio` pod, `vault secrets enable transit`/`vault write -f transit/keys/...` against the `vault` pod). `kubectl exec`/`logs` need one more real, one-time fix this specific kubeadm-via-minikube cluster doesn't set up on its own — see `tasks/phase-4-context.md`'s "P4-4 revisited" entry for the missing `kubeadm-kubelet-api-admin` `ClusterRoleBinding` and why. Then `cargo test --workspace`.


## Гейт кворумной доступности метаданных

Текущий dev-stack намеренно остаётся однократным: postgres.yaml содержит
один экземпляр и ReadWriteOnce. Это удобный стенд, но он не удовлетворяет
целевой доступности 1.3. Отдельный postgres-region-b — асинхронная
межрегиональная репликация и не является синхронной локальной копией.

Перед учением или заявлением целевой доступности запускается:

```bash
./scripts/check-postgres-quorum.sh
```

Регулярный автоматический прогон учений 2.1–2.3 выполняется через
файл `.github/workflows/intra-region-drills.yml` на self-hosted runner с метками
`self-hosted`, `platform-dev`. Он требует реальный HA-профиль и не подменяет
отсутствующий кластер успешным статусом. Для ручного запуска на том же runner:

```bash
./scripts/run-intra-region-drills.sh
```

Прогон продолжает остальные сценарии после отказа одного из них, сохраняет
отдельное свидетельство каждого учения и завершается с ошибкой, если хотя бы
один сценарий не выполнился. Каталоги свидетельств содержат manifest.env,
result.json и логи; их нельзя трактовать как успешные, если итоговый
result.json имеет статус failed.

Гейт проверяет живую базу, а не только YAML: настроенный
synchronous_standby_names, режим synchronous_commit, потоковую репликацию и
наличие хотя бы одной синхронной standby-копии. При текущей конфигурации он
завершается ошибкой и пишет, что единственный экземпляр не удовлетворяет
целевой доступности. Это намеренно не пытается выдать асинхронную копию или
строку настройки за доказательство кворума.

Автоматическое переключение ведущего остаётся обязанностью выбранного
развёртывания (управляемый Postgres, Patroni, Stolon и т.п.). После его выбора
этот же гейт должен проходить до аварии, а учение 2.1 должно подтвердить
переключение под нагрузкой и отсутствие потери подтверждённых записей.


## Эталонный HA-профиль CloudNativePG

В репозитории есть отдельный профиль для проверки требования 1.3. Он не
заменяет текущий `postgres.yaml`, не подключается к существующим данным и не
включается автоматически через `run-platform.sh up`. Это сделано намеренно:
автоматическая замена singleton могла бы уничтожить или скрыть существующие
данные.

Профиль использует CloudNativePG 1.30.0, три экземпляра PostgreSQL 17 и
синхронное подтверждение `any/1` с `dataDurability: required`. Установка
оператора защищена SHA-256 проверкой манифеста:

```bash
./scripts/install-cloudnative-pg.sh
kubectl apply -f k8s/dev-stack/postgres-ha-pv.yaml
kubectl apply -f k8s/dev-stack/postgres-ha.yaml
kubectl -n platform-dev get cluster/postgres-ha -w
kubectl apply -f k8s/dev-stack/pgbouncer-ha.yaml
DATABASE_URL=postgres://platform:platform@127.0.0.1:6433/platform \
  ./scripts/check-postgres-quorum.sh
```

Новый профиль доступен через PgBouncer на `127.0.0.1:6433`; текущий
singleton продолжает обслуживаться на `5432`. Перед переключением приложения
нужны отдельные dump/restore, проверка схемы и явная смена `DATABASE_URL`.
Никакой манифест этого профиля не удаляет текущий PVC.

На одновузловом dev-кластере все три pod могут оказаться на одной физической
ноде. Preferred anti-affinity помогает распределению, но не создаёт
независимые домены отказа. Для доказательства отказа ноды нужны как минимум
три Kubernetes-ноды с корректными topology labels; учение 2.1 всё равно
должно включать нагрузку, остановку текущего primary и проверку всех
подтверждённых записей. Одна только готовность `Cluster` или успешный
конфигурационный гейт учение не заменяет.

Установка оператора и применение этого профиля являются отдельным шагом
развёртывания. Текущая последовательность запуска dev-stack остаётся
неизменной, пока не завершены миграция данных и аварийное учение.
