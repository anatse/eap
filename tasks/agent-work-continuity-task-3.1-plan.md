# Task 3.1 (agent-work-continuity, REQ-AWC-010): план сквозного dogfood

Задача заклеймлена (`ad557e16-6e1f-41b9-aaa6-3a9ab7ba3cd0`), agent run пока не открыт —
открываю после согласования подхода ниже, т.к. это развилка, не решённая в design.md
(см. его раздел «Проверки и выбор harness»: список обязательных fault injection
перечислен, но конкретный механизм «уничтожения среды» и proof-харнесс не выбраны).

## Что уже реально есть (из разведки, не предположение)

- **Checkpoint**: `apps/server/src/agent_checkpoints.rs` — `create_checkpoint` (MCP+REST),
  `resume_checkpoint` (REST-only) делает атомарный claim задачи, fencing
  (`agent_run_fence`, epoch), новый `agent_run` с `parent_run_id`, новый scoped PAT,
  ревокация старого гранта. Артефакты в BlobStore, проверка hash/traversal.
- **External operation**: `crates/metadata/src/external_operation.rs` +
  `apps/server/src/external_operations.rs` — intent/submit/wait/reconcile/cancel,
  реальный REST. `apps/agent-controller/src/external_http.rs` —
  `ExternalHttpAdapter` с `ExternalHttpFault::{None,BeforeSideEffect,AfterSideEffect}`,
  делает настоящий HTTP POST/GET. Ни разу не задействован ни в одном тесте.
- **Диспетчеризация K8s**: `apps/agent-controller/src/lib.rs` — `KubernetesJobClient`,
  реальный `batch/v1 Job` + `v1 Secret`, `RecoveryJobAction` по фазе Job
  (`worker_outcome_missing`, если Job завершился, но воркер не отчитался).
  Есть прецедент реального K8s-теста в этом репо: `crates/agentgw`'s
  `run_validation_job` — "assert, don't silently skip" на реальном кластере
  (`README.md:63`), namespace `ci-jobs` с `NetworkPolicy`, образ
  `docker.io/alpine/git` для checkout + произвольный `image` для команды.
- Кластер доступен локально: `kubectl get nodes` → `fedora Ready` (minikube).

## Чего нет

1. Ни одного теста/скрипта, реально сцепляющего: checkpoint → уничтожение Job/Secret →
   `resume_checkpoint` → новый Job → сверка external operation → `open_merge_request`.
2. MCP не даёt агенту `resume_checkpoint`/external-operation verbs — только REST.
   Proof-скрипт обязан бить в REST напрямую (или через `apps/agent-controller`) для
   этих шагов, MCP — только для `create_checkpoint`/`open_merge_request`.
3. `ExternalHttpAdapter` никогда не гонялся против живого, затем убитого HTTP-респондера.
4. Формат evidence («реальные отказы при отключении защит») нигде не зафиксирован.

## Открытая развилка: что конкретно означает «уничтожение среды» для этого доказательства

**Вариант A. Полный K8s-круг.** Реальный worker-образ (минимальный: `sh`-скрипт,
который курлит `transition_agent_run`/`reconcile_result` с PAT из смонтированного
Secret), реальный `Job` в namespace `ci-jobs`, реальное `kubectl delete job/secret`
как «уничтожение среды», реальный `agent-controller` процесс, поднятый локально,
реально реагирующий на исчезновение Job и диспетчеризующий новый.
— Плюс: максимально честно закрывает REQ-AWC-010 «называть реальные механизмы».
— Цена: нужно написать и загрузить в minikube новый мини-образ (без внешнего
  registry — `minikube image load` с локально собранным `podman build`), поднять
  и удерживать живым `apps/agent-controller` как процесс на время прогона,
  скоординировать таймауты реконсиляции. Реалистично несколько часов работы и
  отладки против живого кластера.

**Вариант B. Прикладной уровень, без реального Job-воркера.** Уничтожение среды
эмулируется на том же уровне, что и у остальных 2.x тестов continuity (судя по
их описаниям в tasks.md: «удалённая среда», «отзыв доступа», «изменившиеся SHA») —
то есть напрямую фенсить/ревокировать старый run (как это уже делает
`create_checkpoint`'s reject-if-fenced проверка) и вызывать `resume_checkpoint`
из новой, независимой сессии/процесса (новый PAT, новый процесс без памяти
старого), без реального K8s Job для воркера. Реальный K8s используется только
там, где он уже реален и проверяем отдельно (диспетчеризация/удаление Job как
факт вызова `KubernetesJobClient`, без полноценного воркера внутри).
— Плюс: реалистично закрывается за один присест, на тех же реальных
  Postgres/BlobStore/git примитивах, что и остальные 2.x задачи этого change.
- Цена: не демонстрирует «настоящего убитого пода», только платформенный
  механизм владения/восстановления — более узкое прочтение REQ-AWC-010,
  чем его сценарий буквально описывает («агент... потерял среду»).

**Вариант C. Гибрид.** Реальный K8s Job dispatch + реальное `kubectl delete`
(без собственного воркер-образа — берём `alpine` с командой `sleep`, что
подтверждает факт диспетчеризации и уничтожения на уровне Job/Secret), а
собственно «работу» (checkpoint save, external op submit) и восстановление
(`resume_checkpoint`, reconcile) ведёт proof-скрипт напрямую через REST/MCP,
не дожидаясь, пока воркер внутри Job что-то сделает сам. `agent-controller`
крутится реально и реально реагирует на исчезновение Job (это и есть
"реальный отказ при отключении защиты" — фенсинг всё ещё держит старую
попытку, даже если Job технически ещё жив/завис).
— Компромисс между A и B: реальное уничтожение инфраструктуры, но без
  нового CI-образа и без ожидания реального воркера внутри Job.

## Рекомендация

Вариант **C**: даёт настоящее разрушение реальной инфраструктуры (Job+Secret в
реальном minikube), не требует нового собственного образа/registry, и
укладывается в разумный объём работы одной сессии. Вариант A остаётся более
полным, но его объём (новый образ, координация живого `agent-controller`,
отладка таймингов реконсиляции) явно выходит за рамки, разумные для одного
захода — стоит рассмотреть отдельной подзадачей/будущим шагом, а не блокировать
3.1 им целиком.
