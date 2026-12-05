# 14. Сценарий AI Programming: текущее состояние и границы MVP

Эта глава связывает уже доступные пользовательские поверхности с целевым
сквозным сценарием из `tasks/multiaagent_env/ai-programming.md` и
`openspec/changes/mvp-ai-programming-path/`. Она нужна, чтобы не принимать
частичную реализацию компонентов за готовый продукт. Статусы задач
проверяйте в OpenSpec: этот раздел описывает контракты и границы, а не
заменяет task checklist.

## 14.1. Что уже можно открыть

- **Диалоги репозитория:** `/repos/:repoId/conversations` и
  `/repos/:repoId/conversations/:sessionId`. Сессии и события хранятся
  постоянно; UI получает новые события через SSE и восстанавливает поток
  после переподключения. Пользователь может вести обычный диалог либо
  отдельный Explorer flow.
- **Explorer:** вопрос создаёт связанную работу; повторный запрос с тем же
  `client_event_id` идемпотентен. Для вопроса отображаются состояния
  выполнения и результат. Запрос и ответ доступны через REST/MCP, поэтому
  MCP-клиент может проводить тот же workflow без web UI.
- **Решение человека:** уточнение, approval/risk approval и acceptance
  фиксируются типизированными действиями/событиями. Они не должны
  моделироваться как свободный текстовый ответ ассистента.
- **Proposal:** `/repos/:repoId/changes/:changeId/view` показывает связанный
  контекст; страница диалога позволяет запросить proposal. Организационный
  каталог моделей доступен по `/orgs/:orgId/models` и поддерживает
  конфигурацию provider/deployment/runtime, credential refs, version history
  и проверки совместимости.
- **Agent execution:** `/repos/:repoId/tasks` показывает специализированную
  очередь задач, а `/agent-grants` разделяет пользовательские credentials и
  Agent Run grants. Managed controller создаёт worker Jobs по профилю и
  deployment; параметры локального стенда приведены в главе 13.
- **Review и проверки:** MR, review comments/tasks, check runs, branch
  protection и merge gate описаны в главах 6–8. Agent Run checkpoints,
  policy decisions и provenance доступны по REST/MCP в предусмотренных
  сценариях.

Наличие маршрута или страницы подтверждает наличие компонента, но не
автоматическую связь между всеми перечисленными этапами.

## 14.2. Целевая последовательность

```text
запрос человека
  → durable conversation / intent
  → Explorer и typed clarification
  → точная версия intent и решение человека
  → OpenSpec proposal и human approval
  → plan / task DAG / managed coding Job
  → ветка, MR, проверки и Dev evidence
  → review work items и независимое разрешение
  → human acceptance точной версии
  → идемпотентная OpenSpec sync/archive
```

Критические требования — сохранить связь и версию каждого объекта, сделать
повторы безопасными после сбоя, не скрывать неопределённость в evidence и
оставлять конечные решения человеку. Подробные критерии и fault cases
зафиксированы в `openspec/changes/mvp-ai-programming-path/specs/` и
`tasks.md`.

## 14.3. Что нельзя считать завершённым по одному компоненту

Не считать весь MVP доказанным только потому, что:

- в UI появился диалог или вопрос Explorer;
- MCP вернул proposal/commit, но commit не связан с одобренной версией
  intent/spec и исходным разговором;
- есть Agent Run, Task или Kubernetes Job, но диспетчер не создал их
  автоматически и идемпотентно из принятого proposal;
- сборка зелёная, но не проверены фактические SHA/config deployed dev-среды;
- review item закрыт автором без независимого resolve;
- UI скрыл кнопку Acceptance, но backend не проверяет те же условия;
- change перемещён в архив без сохранения исходных ссылок и повторяемости
  после crash.

В частности, экран proposal workbench/очереди задач сам по себе не является
доказательством полного OpenSpec proposal → adoption → managed execution →
acceptance flow. Для границ конкретного workbench смотрите его реализацию и
актуальные требования `mvp-ai-programming-path`.

## 14.4. Как проверять статус и продолжать работу

1. Откройте `openspec/changes/mvp-ai-programming-path/tasks.md` и сначала
   проверяйте незавершённые зависимости — не берите поздний этап раньше
   prerequisite.
2. Смотрите acceptance evidence в задаче и соответствующих разделах spec;
   отметка «код написан» не равна наблюдаемому red/green доказательству.
3. Проверьте живой маршрут/экран или MCP schema в текущем развернутом
   экземпляре: сервер, UI и controller могут работать из разных worktree и
   с разными ревизиями.
4. Фиксируйте найденные контрактные расхождения в OpenSpec и доступных
   проектных артефактах, чтобы следующий агент продолжил с проверенного
   состояния.

Текущий checkout содержит незакрытые задачи полного dogfood lifecycle;
перед заявлением о завершении сверяйте актуальный `tasks.md`, поскольку
статус меняется по мере принятия результатов.
