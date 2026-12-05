# Agent Autonomy Policy — design (Owner Design Review)

Статус: проект для Owner Design Review. Не реализовывать до согласования.
Основание: диагностика run `2df0fb10` и Risk Policy & Human Approval Review.

## 1. Разделение слоёв (A/B/C/D)

- **A. Risk Classification** — объективные факты об изменении и классе риска
  (`RiskFacts` → `RiskClass`). Не знает, «нужен ли человек»; только оценивает.
- **B. Authorization** — полномочия агента (ACL, grant, fence, scope, allowed
  tools). Политика автономии **не заменяет** и не ослабляет B.
- **C. Human Approval Policy** — когда и на каком действии требуется человек.
  Именно её делает настраиваемой этот change.
- **D. Merge Policy** — требования к review/merge (branch protection, required
  checks, human merge). Повышенный риск отражается здесь.

Инвариант: C не может ослабить B или D; понижение риска в A не разрешается ради
автономии.

## 2. Действия (Action) × требуемое решение

Действия по возрастанию необратимости:
`workspace_edit` (локально) → `commit` (рабочая ветка) → `push_branch` (рабочая
ветка) → `open_draft_mr` → `merge` → `direct_protected_branch_update` →
`production_operation` → `secret_management` → `permission_escalation`.

## 3. Матрица Risk Fact × Action → Allow / Deny / Human Approval / Additional Review

| Факт \ Действие | workspace_edit | commit | push_branch | draft_mr | merge | protected_direct | prod | secrets | perms |
|---|---|---|---|---|---|---|---|---|---|
| ordinary path | allow | allow | allow | allow | review | human | deny | deny | human |
| `changes_security` (auth/security/crypto) | allow | allow | allow | allow | **add.review** | human | deny | deny | human |
| `changes_shared_dependency` (Cargo.lock/manifests) | allow | allow | allow | **add.review** | add.review | human | deny | deny | human |
| `changes_infrastructure` (k8s/terraform/helm) | allow | allow | human | human | human | human | human | deny | human |
| `changes_public_api` | allow | allow | allow | **add.review** | add.review | human | deny | deny | human |
| `contains_deletion` | allow | allow | human | human | human | human | deny | deny | human |
| `contains_binary` | allow | allow | allow | add.review | add.review | human | deny | deny | human |
| `changes_permission_mode` | human | human | human | human | human | human | deny | deny | human |
| `protected_branch` target | — | — | human | — | human | human | — | — | — |

`allow` — автономно; `human` — human approval; `add.review` — дополнительный
reviewer/check (не блокирует подготовку draft); `deny` — запрещено.
(Значения — предмет настройки политики режима; таблица — базовая линия
Standard Engineering Autonomy.)

Ключевое: `workspace_edit`, `commit`, `push_branch`, `open_draft_mr` **не**
требуют человека для большинства фактов (включая security/dependency), пока
изменение в изолированной ветке; высокий риск переносится в review/merge.

## 4. Наследование и режимы

Порядок разрешения: **Deployment → Organization → Repository → Task**; более
частный уровень переопределяет общий, но **не может ослабить** обязательные
ограничения верхнего уровня без полномочий (аналогично REQ-AEP-002). Нижний
уровень не может, например, разрешить `production_operation` или `secret_management`.

Продуктовые режимы (не обязательная архитектура, удобные пресеты):
- **Strict Control** — как сейчас: HIGH → human на write/commit.
- **Standard Engineering Autonomy** — матрица §3: автономная подготовка в
  изолированной ветке, риск → review/merge.
- **Isolated Benchmark** — ещё шире для benchmark-репозиториев: автономно до
  Draft MR, merge всегда человек; бюджет/attempts закреплены.
- **Custom Policy** — явная матрица.

Минимальная понятная модель для UI: один селектор режима на уровне репозитория +
«дополнительные разрешения» (список переопределений) + read-only показ
унаследованных обязательных ограничений.

## 5. Execution Configuration Pinning & Dispatch Preflight (B-слой, пересечение)

Чтобы согласованная конфигурация не подменялась (F9): закрепить на задаче/run
ожидаемые `runtime`, `profile+version`, `deployment+version`, `image digest`,
`advisor`, `token/tool/model budgets`, `max_attempts`; до первого model call
проверять effective config; при расхождении — блок с понятной причиной или новое
разрешение. Автоматический runtime resolution для незакреплённых задач сохраняется.
(Детали — отдельный design Execution Configuration Integrity; не дублировать.)

## 6. Human Approval Reliability (A-слой, пересечение)

Дефекты: (1) UI показывает уже одобренную evaluation как pending; (2) нет
подтверждения сохранения решения; (3) approval не автоматически продолжает
исполнение; (4) `worker_failed` виден при `waiting_human`; (5) не показаны
действие/reasons/facts/diff/проверки. Минимальный план — §8 отчёта; вероятный
носітель — `managed-agent-operability` (не создавать дублирующий change).

## 7. Проект UI настройки автономности (уровень репозитория)

Экран «Autonomy policy» репозитория:
- текущий режим (селектор) + «Custom» матрица;
- **эффективная политика** (что разрешено) с **источником наследования**
  (deployment/org/repo/task) для каждого правила;
- унаследованные **обязательные ограничения** (нельзя ослабить), помечены;
- **разрешённые переопределения**;
- список **операций, требующих человека** (из матрицы);
- требования **review/merge** по классам;
- предупреждение о последствиях изменения (что именно станет автономным/что
  останется защищённым), без глобального отключения security.

## 8. Acceptance criteria (сводка)

См. AC-01…AC-15 из Owner Decision §8 (HAR) и дополнительно:
- AC-A1: матрица risk×action применяется из политики, не из жёсткого кода.
- AC-A2: наследование Deployment→Org→Repo→Task; нижний не ослабляет верхний.
- AC-A3: HIGH не блокирует draft в изолированной ветке, но повышает review/merge.
- AC-A4: `production`, `secrets`, `permission escalation`, `direct protected
  branch` остаются защищёнными при любом режиме.
- AC-A5: UI показывает эффективную политику и источник.
- AC-A6: evidence сохраняет фактический риск и требования review.
- AC-A7: red→green, acceptance, evidence, merge gates не ослабляются.

## 9. План вертикальных срезов (после Design Review)

1. **S1 (HAR, P0):** исправить отображение approval (per-run evaluations
   отдают approval state; UI скрывает одобренные; явное подтверждение;
   idempotent повтор) — без изменения lifecycle. Носитель: `managed-agent-operability`.
2. **S2 (HAR P0):** continuation после approval (идемпотентный continuation
   intent поверх checkpoint verification/fencing; отдельное «Продолжить» только
   при новом бюджете/конфигурации/разрешении).
3. **S3 (ECI P0):** pinning + dispatch preflight (F9b); блок при недоступности
   согласованной конфигурации.
4. **S4 (Policy):** risk-policy из данных (A+C), режимы, наследование (Deployment→Org→Repo).
5. **S5 (Policy):** UI настройки автономности + матрица + источник.
6. **S6 (Policy):** task-level overrides и evidence сохранения риска в review.
Каждый срез — вертикальный, работающий, с тестом; обязательные инварианты
red→green/acceptance/evidence сохраняются.

## 10. Решения, требующие владельца

1. Утвердить режим по умолчанию (рекомендую Standard Engineering Autonomy) и
   набор режимов (Strict/Standard/Isolated Benchmark/Custom).
2. Подтвердить матрицу §3 (какие факты → allow/human/add.review на draft/merge).
3. Разрешить ли в S1/S2 работать в `managed-agent-operability` (не новый change)
   и создать новый change только для C (autonomy policy).
4. Политика продолжения после approval: автоматический идемпотентный continuation
   при неизменном бюджете/конфигурации — предпочтительно (Owner Decision §4);
   подтвердить.
5. Кто имеет полномочия менять обязательные ограничения org/deployment уровня.
