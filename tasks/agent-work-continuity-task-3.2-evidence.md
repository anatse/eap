# Task 3.2: внешний Dev dogfood протокола continuity

Дата проверки: 2026-09-18. Репозиторий: `enterprise-git-platform`.

## Реальная внешняя интеграция

Проверка выполнена через Kubernetes Jenkins в namespace `platform-dev`, а
не через reference adapter:

- pod Jenkins: `jenkins-94d6b788f-cwzdd`;
- job: `platform-demo-1789739177574240`;
- job использовал реальный Jenkins REST API и callback в Dev server;
- сервер был запущен из release-сборки `apps/server`.

Jenkins обработал два разных commit SHA на общем Dev:

1. `44392638127a051d0b6ac904d67f76ff478fa827` — успешная проверка, создан
   deployment-scoped Check Run;
2. `f24106cb8901e03733dbb3b6d6c208ce3e164b14` — намеренно падающая проверка
   с failure-summary comment.

Итог внешнего сценария: **19 passed, 0 failed**. Дополнительно проверен
подделанный callback: Jenkins build завершился с `signature mismatch`, а
дополнительный Check Run не появился.

## Kill/recovery и continuity

Отдельное evidence реального continuity-протокола зафиксировано в
`tasks/agent-work-continuity-task-3.1-evidence.md`:

- checkpoint: `427cc255-e3aa-47cb-93e2-d9be958d78ae`;
- исходный failed run: `2fa37246-804c-476a-b43f-dfe1e3c115d5`;
- continuation run: `fef95cc3-aacc-4119-87fd-7955569a36bb`;
- recovery Job: `agent-recovery-79bb8a02-4429-4e81-9698-3f8da06f-d40d67110bc6a75b`;
- merge request: `38915bb3-69f4-4e60-b9a3-930edf3bb49e`.

В ходе этой проверки был удалён реальный Kubernetes Job/agent environment,
после чего продолжение восстановило checkpoint в новом Job. Старый callback
token был отозван; повторное использование старого токена не принималось.
Таким образом, Jenkins подтверждает внешний trigger/reconcile/callback, а
continuity evidence — восстановление после потери исполнителя без
продолжения старого процесса.

Документ не приписывает reference adapter свойства реального Dev и не
утверждает повторный deploy там, где зафиксирован только reconcile.
