# agent-autonomy-policy Specification

## Purpose

TBD - created by archiving change agent-autonomy-policy. Update Purpose after archive.

## Requirements

### Requirement: Режим автономности наследуется и по умолчанию строгий
<!-- id: REQ-AAU-001 -->
Платформа MUST поддерживать два режима human approval policy: `strict_control` и `standard_engineering_autonomy`. Для репозитория без явной настройки MUST действовать `strict_control` — существующее поведение. Режим MUST разрешаться по цепочке Deployment → Organization → Repository → Task; более частный уровень MAY ужесточить политику, но MUST NOT ослабить обязательное ограничение вышестоящего уровня. Задача MUST NOT расширять собственные полномочия. Включать `standard_engineering_autonomy` MAY только уполномоченный человек или администратор в пределах действующих обязательных политик; агент MUST NOT менять режим или policy source. Режим MUST быть частью существующей policy projection с источником наследования.

#### Scenario: Существующий репозиторий остаётся строгим
- **WHEN** у репозитория нет настройки автономности
- **THEN** действует `strict_control`, и прежние human gates не меняются

#### Scenario: Наследование не ослабляет верхний уровень
- **WHEN** организация запрещает автономное действие, а репозиторий включает `standard_engineering_autonomy`
- **THEN** запрет организации сохраняется, и действие остаётся заблокированным

#### Scenario: Агент не включает автономность сам
- **WHEN** agent-token пытается изменить режим автономности
- **THEN** изменение отклоняется действующей authorization-проверкой

### Requirement: Standard Engineering Autonomy готовит Draft MR без лишних approvals
<!-- id: REQ-AAU-002 -->
В `standard_engineering_autonomy`, в утверждённом scope, managed-агент MUST выполнять без промежуточного human approval: изучение кода, изменение тестов и исходников (включая auth-код в разрешённых путях), изменение разрешённых dependency manifests и lockfiles, обязательные проверки, red→green, commit, публикацию в разрешённую рабочую ветку и создание Draft MR. HIGH risk facts MUST сохраняться в `RiskFacts`, `risk_class`, policy evaluation и evidence; они MUST NOT понижаться до LOW/MEDIUM. Высокий риск MUST влиять на требования review/merge, но MUST NOT автоматически блокировать разрешённую подготовку изменения. Изменения auth, dependencies или infrastructure MUST NOT считаться автоматически безопасными: scope, paths, grant, branch protection и проверки продолжают действовать.

#### Scenario: Auth-изменение готовится без промежуточного approval
- **WHEN** Standard-режим, файл `src/auth/session.rs` входит в approved scope и risk facts содержат `changes_security`
- **THEN** `propose_file_change` и создание Draft MR разрешены без human approval
- **AND** evaluation сохраняет `changes_security` и фактический `risk_class`

#### Scenario: Разрешённый Cargo.lock не даёт лишний gate
- **WHEN** dependency manifest/lockfile входит в approved scope
- **THEN** подготовка и Draft MR не требуют отдельного human approval
- **AND** `changes_shared_dependency` остаётся в evidence и влияет на review/merge

#### Scenario: Merge не становится автономным
- **WHEN** агент пытается слить собственный Draft MR
- **THEN** действующий merge gate и требование человека сохраняются

### Requirement: Обязательные границы сильнее режима автономности
<!-- id: REQ-AAU-003 -->
`standard_engineering_autonomy` MUST NOT ослаблять grant/authorization, approved scope, allowed paths, branch protection, System Development Context, execution configuration integrity, checkpoint/fencing, token/tool/model budgets, обязательный red→green, independent acceptance, review и merge policy. Агент MUST NOT самостоятельно расширять scope, менять собственные полномочия, ослаблять политику, обходить protected branch rules, получать неразрешённые секреты, выполнять production operations или принимать/сливать собственный результат. Privileged CI side effects, credentials, automatic deployment и внешние записи MUST оставаться под действующими gates. Изолированная Git-ветка MUST NOT считаться достаточным доказательством безопасности.

#### Scenario: Выход за scope блокируется
- **WHEN** Standard-режим, но запрошенный путь вне approved paths или protected branch
- **THEN** действие блокируется с конкретным правилом и источником ограничения

#### Scenario: Секреты и production остаются закрытыми
- **WHEN** агент запрашивает secret management, production operation или изменение полномочий
- **THEN** действующий запрет или human approval сохраняется независимо от режима

### Requirement: Effective policy и причина блокировки видимы
<!-- id: REQ-AAU-004 -->
Существующие настройки репозитория MUST показывать выбранный режим, эффективную политику, источник наследования, разрешённые действия, обязательные ограничения, операции, требующие человека, и требования review/merge. REST, MCP, managed worker и Model Gateway MUST применять одну и ту же resolved policy. При блокировке MUST показываться конкретное правило и источник ограничения. Отдельный большой административный интерфейс MUST NOT вводиться. Существующие S1/S2/S3 contracts, red→green, acceptance, review и merge gates MUST сохраняться.

#### Scenario: Владелец видит эффективную политику
- **WHEN** владелец открывает настройки репозитория
- **THEN** показаны режим, источник наследования, разрешённые действия и оставшиеся human gates

#### Scenario: Блокировка объясняет правило
- **WHEN** действие отклонено в Standard-режиме
- **THEN** ответ называет правило и уровень политики, который его установил
