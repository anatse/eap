# Task 3.1: dogfood Dev через реальный Jenkins

Дата прогона: 2026-09-18. Репозиторий: `enterprise-git-platform`.

## Живой Dev-прогон

Проверка выполнена на живом Dev-стенде: release-процесс `apps/server`,
Kubernetes Jenkins pod `jenkins-94d6b788f-cwzdd` в namespace `platform-dev`
(host-network, порт 8090), а также реальные Postgres, Keycloak, MinIO и
Redpanda. Jenkins job создавался через REST API и исполнял
`demo/jenkins/Jenkinsfile.example`, а не тестовый адаптер.

Для двух последовательных версий одного Dev-изменения получены:

1. commit `44392638127a051d0b6ac904d67f76ff478fa827`: реальный `build.sh`
   завершился успешно, Jenkins сообщил `conclusion=success`, Check Run
   содержал фактический Jenkins `target_url`;
2. commit `f24106cb8901e03733dbb3b6d6c208ce3e164b14`: реальный `build.sh`
   завершился ошибкой, Jenkins сообщил `conclusion=failure`, платформа
   записала failure-summary comment.

Итог внешнего прогона: **19 passed, 0 failed**.

## Защиты и отказовые ветви

- forged signature был отправлен непосредственно на Generic Webhook Trigger;
  Jenkins создал failed build, console log содержит `signature mismatch`,
  новый Check Run не появился;
- Jenkins checkout выполнял точный `newSha` и проверял фактический `HEAD`,
  поэтому версия не подменяется текущим состоянием ветки;
- отдельное continuity evidence содержит реальное уничтожение Kubernetes
  Job/agent environment, потерю внешнего респондера, холодное восстановление
  из BlobStore и отзыв старого доступа:
  `tasks/agent-work-continuity-task-3.1-evidence.md`;
- reference adapter не выдавался за доказательство Dev-поведения.

## Артефакты

- Jenkins job: `platform-demo-1789739177574240`;
- успешный внешний check: Jenkins job build 3;
- forged callback: Jenkins job build 4;
- Kubernetes workload: `deployment/jenkins` в `platform-dev`;
- continuity recovery Job: `agent-recovery-79bb8a02-4429-4e81-9698-3f8da06f-d40d67110bc6a75b`.
