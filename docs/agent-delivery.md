# From a requirement to a merge request

**English · [Русский](#требование-проверка-и-mr)**

The [agent showcase fixture](../demo/fixtures/agent-showcase/) contains the requirement [REQ-AUTH-001](../demo/fixtures/agent-showcase/openspec/specs/session-authentication/spec.md) and its [verification configuration](../demo/fixtures/agent-showcase/.platform/verify.yaml).

1. Open the requirement in the platform's **Specification** tab. The scenario defines the expected response when a session has expired.
2. Give an authorized agent the task of implementing the requirement. The agent changes the session implementation and runs validation for its branch.
3. Open the resulting MR. Review the requirement reference on **Overview**, inspect the change on **Diff**, and open the `agent/validate` result on **Builds**.

![Tasks inside the engineering change in the current interface](images/eap-change-tasks.png)

*Playwright capture of the current interface with sample data.*

The [Compose demo](../DEMO.md) seeds a separate MR for exploring code review. See [managed execution](../openspec/specs/managed-agent-execution/spec.md) and the [validation image guide](validation-image.md) for the agent workflow.

## Требование, проверка и MR

В [демо-фикстуре](../demo/fixtures/agent-showcase/) есть требование [REQ-AUTH-001](../demo/fixtures/agent-showcase/openspec/specs/session-authentication/spec.md) и [конфигурация проверки](../demo/fixtures/agent-showcase/.platform/verify.yaml).

1. Откройте требование во вкладке **Specification**. Сценарий задаёт ожидаемый ответ для истёкшей сессии.
2. Поручите авторизованному агенту реализовать требование. Агент меняет обработку сессии и запускает проверку своей ветки.
3. В полученном MR найдите ссылку на требование на вкладке **Overview**, изучите изменения во вкладке **Diff** и откройте результат `agent/validate` на вкладке **Builds**.

![Задачи в карточке инженерного изменения в текущем интерфейсе](images/eap-change-tasks.png)

*Снимок текущего интерфейса через Playwright с демонстрационными данными.*

[Комплект установки](ru/demo-install.md) создаёт отдельный MR для знакомства с интерфейсом ревью. Смотрите [настройку агента](ru/manual/15-agent-setup.md) и [руководство по образу проверки](validation-image.md).
