# Agent Autonomy Policy — управляемая инженерная автономность

## Why

Владелец не должен вручную одобрять каждое обычное инженерное изменение. Сейчас
риск-политика жёстко задана в коде (`crates/metadata/src/risk_policy.rs`): набор
HIGH-фактов (security/auth, shared dependency/Cargo.lock, infrastructure, public
API, protected branch, deletion, binary, permission-mode) при любом совпадении
даёт `human_gate`/`escalate` на **каждое действие**, независимо от того, что агент
пишет лишь в изолированную рабочую ветку и открывает Draft MR. Настройки
`agent_run_path_policy` (REQ-AEP-002) действуют только для LOW/MEDIUM и не
понижают HIGH; пользовательской настройки автономности нет.

Подтверждено диагностикой (run `2df0fb10`): `src/auth/session.rs` →
`changes_security`, `Cargo.lock` → `changes_shared_dependency` → HIGH → human gate
на `propose_file_change`, хотя изменение безопасно для изолированной ветки.
Также подтверждено: frontend не отражает уже одобренную evaluation
(`web/src/pages/AgentActivityPage.tsx:546-548,791`), approval не даёт
автоматического continuation, и нет настройки автономии.

Направление не дублирует активные changes: `agent-run-action-scoped-protection`
(per-action `protected_branch`), `repo-scoped-agent-path-policy` (allowlist путей
для LOW/MEDIUM), `agent-native-sdd` (risk facts), `managed-agent-operability`
(human approval UX/operability).

## What changes

Новая capability `agent-autonomy-policy`: разделение четырёх слоёв —
**A** risk classification (объективные факты), **B** authorization (полномочия
агента), **C** human approval policy (когда/на каком действии нужен человек),
**D** merge policy (review/merge требования). Высокий риск **не** запрещает
подготовку изменения в изолированной ветке; он сохраняется в evidence и влияет на
требования review/merge.

Наследуемая политика **Deployment → Organization → Repository → Task**; верхний
уровень задаёт обязательные ограничения, нижний не может их ослабить без
полномочий. Продуктовые режимы (не обязательная архитектура): Strict Control,
Standard Engineering Autonomy, Isolated Benchmark, Custom Policy. Матрица
`Risk Fact × Action → allow/deny/human approval/additional review`. Отдельный
проект UI настройки автономности на уровне репозитория с показом эффективной
политики и источника наследования.

**Не входит:** глобальное отключение security controls; понижение формального
класса риска ради автономности; обход red→green, acceptance, evidence, merge
gates; дублирование authorization (политика не заменяет ACL/grant/fencing);
production implementation на этом этапе.

## Impact

- Capability: новая `agent-autonomy-policy`; углубляет `agent-execution-policy`
  (REQ-AEP-001/002/003) и связывается с `agent-run-action-scoped-protection`.
- Код (будущий): `crates/metadata/src/risk_policy.rs` (источники фактов →
  политика, а не жёсткие HIGH), `crates/agentgw/src/gateway/run_policy.rs`
  (approval/verdict по действию), `apps/server/src/agent_run_path_policy.rs`
  (наследование), `apps/server/src/agent_runs.rs` (approval/continuation),
  managed controller/worker (continuation intent), `web` (UI).
- Пересечения: System Development Context (не дублировать идентичность линии
  разработки), `managed-agent-operability` (HAR UX), `repo-scoped-agent-path-policy`.
- Статус: **предложение на рассмотрение**. Реализация — после Owner Design Review.

## Owner Decision (2026-12-07)

S4 GO. Минимальный контракт — `specs/agent-autonomy-policy/spec.md`
(REQ-AAU-001…004) и `tasks.md`: два режима, Strict по умолчанию, Standard
готовит проверенный Draft MR, обязательные границы и merge/review сохраняются.
Реализация — после merge и adoption.
