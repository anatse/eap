# Delivering the same requirement with OpenSpec, Orca and EAP

**English · [Русский](#русский)**

Use the same change in each workflow: reject expired sessions and verify the behavior before merging.

| Tool | Where the requirement lives | Agent work | Verification in review |
| --- | --- | --- | --- |
| Upstream OpenSpec | The repository keeps the current specification and a change's proposal, spec delta and tasks. | An AI coding assistant applies the change through OpenSpec's workflow. | Run the verification command and carry its result to the PR using the Git host or CI integration. |
| Orca by StablyAI | An OpenSpec specification can live in the repository opened in an Orca worktree. | Orca launches coding assistants and manages worktrees. An assistant's OpenSpec skill supplies the spec workflow. | Orca can show PR checks and send failures back to an agent. The Git host and CI run and record the checks. Any additional verification supplied by an agent plugin belongs to that plugin. |
| EAP | OpenSpec defines the requirement. An adopted engineering change exposes work packages and dependencies to the platform. | A managed worker or external MCP agent operates within its grants. The task, run, and resulting artifacts remain linked. | The change view collects runs, merge requests, and checks. Configured gates use recorded evidence for the candidate revision. |

### Which should I choose?

- **OpenSpec** when the gap is a common way to write requirements and proposals in the repository. Keep the Git host and CI workflow your team already has.
- **Orca** when the gap is supervision of multiple coding sessions from a developer's workspace. Git worktrees isolate parallel changes and the host still supplies PR status.
- **EAP** when the gap is coordination and acceptance across a team. Run external MCP agents and managed Kubernetes workers on different tasks in the same engineering change. Review the shared record of permissions, runs, candidate commits, and checks before advancing.

Sources and example: [upstream OpenSpec](https://github.com/Fission-AI/OpenSpec), [StablyAI Orca](https://github.com/stablyai/orca), [platform walkthrough](agent-delivery.md).

## Русский

Пример для всех трёх инструментов — отклонить истёкшую сессию и проверить поведение до слияния.

| Инструмент | Где хранится требование | Работа агента | Проверка в ревью |
| --- | --- | --- | --- |
| Upstream OpenSpec | В репозитории находятся действующая спецификация, предложение, дельта и задачи изменения. | Ассистент выполняет изменение по процессу OpenSpec. | Результат проверки передаёт в PR используемый Git-хостинг или интеграция CI. |
| Orca от StablyAI | Спецификация OpenSpec может лежать в репозитории, открытом в worktree Orca. | Orca запускает ассистентов и управляет worktree. Процесс OpenSpec выполняет соответствующий навык ассистента. | Orca показывает проверки PR и может передать сбой агенту. Git-хостинг и CI запускают проверки и сохраняют результаты. Дополнительные проверки, поставляемые плагином, относятся к этому плагину. |
| EAP | Требование задаётся в OpenSpec. Принятое инженерное изменение связывает задачи и их зависимости. | Управляемый исполнитель или внешний MCP-агент работает в рамках выданных прав. Задача, запуск и артефакты остаются связанными. | Карточка изменения собирает запуски, MR и проверки. Настроенные гейты используют доказательства для коммита кандидата. |

### Что выбрать

- **OpenSpec**, если нужен единый формат требований и предложений в репозитории. Можно сохранить существующие Git-хостинг и CI.
- **Orca**, если нужно следить за несколькими агентными сессиями с рабочего места. Изолируйте правки в worktree и проверяйте результаты через существующий Git-хостинг.
- **EAP**, если нужна координация и приёмка на уровне команды. Внешние MCP-агенты и управляемые исполнители в Kubernetes могут вести разные задачи одного изменения. Перед продвижением команда сверяет права, запуски, версии кандидатов и проверки по общей истории.

В таблице описан реализованный сценарий платформы. Будущие возможности ведутся в [карте проекта](../openspec/project.md). [Upstream OpenSpec](https://github.com/Fission-AI/OpenSpec) · [StablyAI Orca](https://github.com/stablyai/orca) · [Сценарий платформы](agent-delivery.md#требование-проверка-и-mr)
