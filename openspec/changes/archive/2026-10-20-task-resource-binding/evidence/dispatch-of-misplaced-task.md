# Прогон dispatch для чужой копии задачи

Дата: 2026-10-20. База: `master` `7c60dabd6` (без изменений `adopt`). Раздел 7.5 архитектуры v2 оставлял
гипотезой, что при fan-out managed dispatcher отправит агента выполнять задачу
бэкенда в репозитории фронтенда. Это проверено на части пути, которая есть на стороне платформы.

## Что запускалось

Временный тест (не закоммичен, удалён после прогона) повторяет тест задачи 1.1
(`parse_tasks`, `replace_changes`, merge route, `reconcile_all_merged_proposals`), затем берёт
задачу-копию строки 1.1 во фронтенде (строка привязана к бэкенду) и вызывает через настоящий
роутер с ролью Maintainer у «controller» то, что делает controller:

1. `POST /repos/{frontend}/managed-job-intents` (`managed_job_intents::reserve`);
2. `POST /repos/{frontend}/agent-runs` с `agent_task_id` этой задачи.

## Результат

```
SCRATCH backend ["1.1", "1.2", "2.1"] frontend ["1.1", "1.2", "2.1"]
SCRATCH frontend holds task b8132ca3-… title "Implement OpenSpec task 1.1: Build the model (Sonnet; репозиторий: backend-…; REQ-X-001)"
SCRATCH reserve in frontend: 200 OK {"…","task_id":"b8132ca3-…","attempt":1,"run_id":null,"state":"pending",…}
SCRATCH run in frontend: 201 Created repo_id="abb55394-…" task="b8132ca3-…"
test result: ok. 1 passed; ... finished in 4.69s
```

Платформа принимает резерв и создаёт run во фронтенде для задачи, чей текст сам называет
репозиторий бэкенда. Только связь «задача принадлежит репозиторию» по `agent_task.repo_id`
проверяется (`managed_job_intents.rs`, `reserve`), проверки, что строка спекификации предназначена
этому репозиторию, нет.

## Что не проверено

- Выбор intent'а controller'ом, запуск Job и работа worker'а с этой задачей (нужен кластер). То,
  что агент действительно будет выполнять задачу бэкенда в фронтенде, остаётся выводом из того,
  что worker получает repo и текст из этой же строки задачи.
- Профиль `coding` в тесте не существует в каталоге; резерв этого не проверяет.
