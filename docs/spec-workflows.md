# Delivering the same requirement with OpenSpec, Orca and Enterprise Git Platform

**English · [Русский](#русский)**

Use the same change in each workflow: reject expired sessions and verify the behavior before merging.

| Tool | Where the requirement lives | Agent work | Verification in review |
| --- | --- | --- | --- |
| Upstream OpenSpec | The repository keeps the current specification and a change's proposal, spec delta and tasks. | An AI coding assistant applies the change through OpenSpec's workflow. | Run the verification command and carry its result to the PR using the Git host or CI integration. |
| Orca by StablyAI | An OpenSpec specification can live in the repository opened in an Orca worktree. | Orca launches coding assistants and manages worktrees. An assistant's OpenSpec skill supplies the spec workflow. | Orca can show PR checks and send failures back to an agent. The Git host and CI run and record the checks. Any additional verification supplied by an agent plugin belongs to that plugin. |
| Enterprise Git Platform | The repository stores the OpenSpec files. The platform projects requirements and scenarios into the repository UI. | An authorized agent uses the requirement context and opens a linked MR. | The MR shows the verification recorded for its commit. Configured required checks can gate merge. |

Sources and example: [upstream OpenSpec](https://github.com/Fission-AI/OpenSpec), [StablyAI Orca](https://github.com/stablyai/orca), [platform walkthrough](agent-delivery.md), [platform roadmap](../openspec/project.md).

## Русский

Пример для всех трёх инструментов — отклонить истёкшую сессию и проверить поведение до слияния.

| Инструмент | Где хранится требование | Работа агента | Проверка в ревью |
| --- | --- | --- | --- |
| Upstream OpenSpec | В репозитории находятся действующая спецификация, предложение, дельта и задачи изменения. | Ассистент выполняет изменение по процессу OpenSpec. | Результат проверки передаёт в PR используемый Git-хостинг или интеграция CI. |
| Orca от StablyAI | Спецификация OpenSpec может лежать в репозитории, открытом в worktree Orca. | Orca запускает ассистентов и управляет worktree. Процесс OpenSpec выполняет соответствующий навык ассистента. | Orca показывает проверки PR и может передать сбой агенту. Git-хостинг и CI запускают проверки и сохраняют результаты. Дополнительные проверки, поставляемые плагином, относятся к этому плагину. |
| Enterprise Git Platform | Файлы OpenSpec хранятся в Git. Платформа показывает требования и сценарии в интерфейсе репозитория. | Авторизованный агент использует контекст требования и открывает связанный MR. | В MR отображается результат для его коммита. При настроенной обязательной проверке результат влияет на допуск к слиянию. |

В таблице описан реализованный сценарий платформы. Будущие возможности ведутся в [карте проекта](../openspec/project.md). [Upstream OpenSpec](https://github.com/Fission-AI/OpenSpec) · [StablyAI Orca](https://github.com/stablyai/orca) · [Сценарий платформы](agent-delivery.md#требование-проверка-и-mr)
