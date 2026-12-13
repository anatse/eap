# SDEL L2 — пакет обоснования понижения required-сценариев

Состав пакета (принят владельцем 2026-12-13):

- baseline required: 24;
- candidate required: 9;
- required → optional (downgrades): 15;
- removals: 0.

Pinned coordinates (candidate SHA, target-base, target branch, accepted baseline,
binding generation) в этом файле намеренно НЕ фиксируются: файл входит в коммит,
который сам меняет голову кандидата. Они хранятся отдельной durable decision
record после стабилизации head и перепроверяются непосредственно перед выдачей
авторизаций.

Fingerprints в таблицах — значения, зафиксированные в принятом 2026-12-13
составе (cag-fp/1). Авторитетная перепроверка канонической идентичности и
fingerprint выполняется платформой при выдаче каждой авторизации; расхождение —
стоп-условие, а не молчаливое принятие.

## 1. Обязательства, остающиеся required (9)

Каждое подтверждено объявленной задачей .platform/tasks.yaml и trusted
exact-SHA acceptance на голове кандидата.

| # | Requirement | Scenario | Canonical ID | verify context | Adopted task |
|---|---|---|---|---|---|
| 1 | REQ-SDEL-001 | Функциональное изменение без delta | PROV-SCEN-REQ-SDEL-001-Функциональное-изменение-без-delta | ci/sdel-functional-without-delta | 2.1 (cc39d0b9) |
| 2 | REQ-SDEL-001 | Классификация не подменяет repository change | PROV-SCEN-REQ-SDEL-001-Классификация-не-подменяет-repository-change | ci/sdel-classification-bypass | 2.1 (cc39d0b9) |
| 3 | REQ-SDEL-004 | Задача материализована под hold | PROV-SCEN-REQ-SDEL-004-Задача-материализована-под-hold | ci/sdel-l1-adoption-held-change | 1.1–1.3 (460b2376) |
| 4 | REQ-SDEL-004 | Change hold против task release | PROV-SCEN-REQ-SDEL-004-change-hold-против-task-release | ci/sdel-l1-change-hold-blocks-claim | 1.2 (dbe4a09e) |
| 5 | REQ-SDEL-004 | Task hold переживает release change | PROV-SCEN-REQ-SDEL-004-task-hold-переживает-release-change | ci/sdel-l1-task-hold-survives-release | 1.1–1.3 (460b2376) |
| 6 | REQ-SDEL-005 | Held task не запускается | PROV-SCEN-REQ-SDEL-005-held-task-не-запускается | ci/sdel-l1-held-task-no-run | 1.1–1.3 (460b2376) |
| 7 | REQ-SDEL-009 | Redeploy не запускает blocked | PROV-SCEN-REQ-SDEL-009-redeploy-не-запускает-blocked | ci/sdel-l1-cancelled-stay-blocked | 1.3 (1d0d4431) |
| 8 | REQ-SDEL-009 | Старый controller и новый hold | PROV-SCEN-REQ-SDEL-009-Старый-controller-и-новый-hold | ci/sdel-l1-old-controller-hold | 1.3 (1d0d4431) |
| 9 | REQ-SDEL-009 | Pending intent предыдущей версии | PROV-SCEN-REQ-SDEL-009-pending-intent-предыдущей-версии | ci/sdel-l1-pending-intent-held | 1.3 (1d0d4431) |

Семь восстановленных обязательств L1 (строки 3–9) остаются required: их
реализация влита в кандидат и имеет исполняемую проверку.

## 2. Понижаемые обязательства (15)

Условие восстановления для всех пятнадцати одно по существу и проверяемо:
обязательство возвращается в required, когда названная adopted task переходит
в done и для сценария появляется trusted exact-SHA acceptance на актуальной
голове кандидата. До этого сценарий остаётся optional и НЕ засчитывается как
выполненный — отсутствие проверки не выдаётся за успех.

| # | Requirement | Scenario | Canonical ID | Old fingerprint | New fingerprint | Rationale | Adopted task |
|---|---|---|---|---|---|---|---|
| 1 | REQ-SDEL-002 | Исправление без delta | PROV-SCEN-REQ-SDEL-002-Исправление-без-delta | cag-fp/1:75ea02203ccf1093d6380a95148c9c9968d98bbd99c8c6c52caaa52cdbe39668 | cag-fp/1:c691425a46d0ed55ba6ab70473ae269eca3687e6ffc835c7c1f924360bb519af | Correction-artifacts (refs, observed/expected, reproduction) не входят в scope кандидата: он закрывает только change_class и отказ от классификации-обхода. | 2.2 (48bbb89e) |
| 2 | REQ-SDEL-002 | Фиктивная delta | PROV-SCEN-REQ-SDEL-002-Фиктивная-delta | cag-fp/1:ae92f1ff0a26c5fbdf47517d4c4376819b30c942f44578bd1968ded673dde735 | cag-fp/1:aff0743f5b10f3afdd19ea4916fdcb0cda00c827d585aa83f6061644842dd597 | То же: correction class без структурированных артефактов в кандидате не реализован, проверять нечего. | 2.2 (48bbb89e) |
| 3 | REQ-SDEL-003 | Trace после archive | PROV-SCEN-REQ-SDEL-003-trace-после-archive | cag-fp/1:a60c004ec6df0fa0e42098fdb40ae50e39779f28943ab818f978cf9db1d064f4 | cag-fp/1:fb5fa4d367d7a5460dd5d4e4fb140216c235b2269662080819d1bd310d4b287a | Непрерывность trace через archive относится к этапу 2.2; в кандидате нет исполняемого пути archived change. | 2.2 (48bbb89e) |
| 4 | REQ-SDEL-005 | Released task ждёт DAG | PROV-SCEN-REQ-SDEL-005-released-task-ждёт-dag | cag-fp/1:d1f72dbc4c3a958da4b719cf5502f8fcdf320785c77a642d968eab811fa92e1f | cag-fp/1:301291916427376370802daaf879eaf8b01236541b09a26fd7d4598327dc5450 | Ожидание DAG после release — свойство execution start policy (3.3). Кандидат снимает hold, но policy ещё не введена. | 3.3 (459118f3) |
| 5 | REQ-SDEL-006 | Strict совместим с auto-release | PROV-SCEN-REQ-SDEL-006-strict-совместим-с-auto-release | cag-fp/1:8b266315b5ebec71b39f37baa6ee3ec8a85e89b8e0cb3deb95f1f8ee8135f2a6 | cag-fp/1:eeac46b85f7f99662ce3697af63e6bb7bb6138e79f8b0a27f4dc5e67ddccce41 | Матрица Autonomy и auto-release не реализована в кандидате (3.3). | 3.3 (459118f3) |
| 6 | REQ-SDEL-006 | Standard не обходит hold | PROV-SCEN-REQ-SDEL-006-standard-не-обходит-hold | cag-fp/1:cb60c6e7c82ccd803d3cf84b2fd8c97fc4e2c8fd7ab8752feb24a8043436b564 | cag-fp/1:808ccd891fc9aff3242f764453edb6838d4ceea8f4d3d5e4165dde5a79335fff | Требует введённой execution start policy; в кандидате Standard не различается по поведению release. | 3.3 (459118f3) |
| 7 | REQ-SDEL-006 | Hold после pending intent | PROV-SCEN-REQ-SDEL-006-hold-после-pending-intent | cag-fp/1:68d09cb3fbf7b51408a08cd1f8a0ddf2b3d336ae71a2b333be94cc5d779ad847 | cag-fp/1:9b79dc5e38865948e6dfd60581a340903900ae173a493a297bf07dd848d2b7c7 | Переход pending intent после auto-release — 3.3. Существующий hold после pending intent покрыт required-сценарием REQ-SDEL-009. | 3.3 (459118f3) |
| 8 | REQ-SDEL-006 | Hold после claim | PROV-SCEN-REQ-SDEL-006-hold-после-claim | cag-fp/1:fd13495c2e9f2d2742cb3e5525babe46c7dfd5ac0cada9c9aa4cc548ee811dd4 | cag-fp/1:3de3af32e94ced9bef827271bf00647844566efee848d8d1d392e5284400c991 | То же для claim-пути; поведение claim под hold уже проверяется required-сценарием REQ-SDEL-004. | 3.3 (459118f3) |
| 9 | REQ-SDEL-007 | Change-level конфигурация | PROV-SCEN-REQ-SDEL-007-change-level-конфигурация | cag-fp/1:5a4b7d214ec43c3508cfb48c60a021f5a283d3f91ca0e9d6f89a6fc4f2b01201 | cag-fp/1:512f8f5a21ac870bbda3f9bd67ba3bc8f0cddb2a0842c8f0ab34c954b1704ff1 | Requested intent и resolved configuration — 3.1; в кандидате нет модели конфигурации. | 3.1 (792536cf) |
| 10 | REQ-SDEL-007 | Partial → Full | PROV-SCEN-REQ-SDEL-007-partial-full | cag-fp/1:67675880a59f190d39c62e75f866bc1e89440ee1f418c0e8343392ec4ac7477b | cag-fp/1:dbd7fcedc62f25cb017c9980f7ac9aa7d00aa0af77b3fc747566b9a2b6eca781 | Матрица сужения profile/deployment — 3.1. | 3.1 (792536cf) |
| 11 | REQ-SDEL-007 | Full → Auto запрещён | PROV-SCEN-REQ-SDEL-007-full-auto-запрещён | cag-fp/1:f6a9b765760b84012f88fb9e28c4ad413507ba737a9193a7eead16a3ecb3d01c | cag-fp/1:bc8e9c11393768c00f67e5c66f5f4894e6a14a6b569994c31e9eb887e44f2d66 | То же; запрет перехода требует самих пинов, которых в кандидате нет. | 3.1 (792536cf) |
| 12 | REQ-SDEL-008 | Legacy Partial | PROV-SCEN-REQ-SDEL-008-legacy-partial | cag-fp/1:83206dbb57ee7985a7753eb341e188e138102cac33fc5ab36b24d1083f3f30d6 | cag-fp/1:25b146d085ff92ece05fbb6136f7ea6fcca28f98ca0311bff6adb705757dcda3 | Legacy compatibility pins — 3.2; в кандидате пинов нет. | 3.2 (2d738327) |
| 13 | REQ-SDEL-008 | Конфликт typed и legacy | PROV-SCEN-REQ-SDEL-008-Конфликт-typed-и-legacy | cag-fp/1:6b1238879a5fa7ec7dcf0d43af4135e218f6c33fbee91792db33afbc338f132f | cag-fp/1:25cc503d6cec08f80c77929d0fd007109d9b6b9df07bfd860bcbd63db840d85f | Fail-closed на конфликте двух источников пинов — 3.2. | 3.2 (2d738327) |
| 14 | REQ-SDEL-010 | Несколько блокеров | PROV-SCEN-REQ-SDEL-010-Несколько-блокеров | cag-fp/1:d9f313fd96074e71eaddd4ee647fdf15d7901d08da1e5a355f4be5ed9b1c07ad | cag-fp/1:07cee72998bd7df0b1bfa26f6d91e0f717f9feee1c48bcb0db2e7d889ec8d42f | Единая eligibility projection с несколькими блокерами — 4.1; кандидат не вводит projection. | 4.1 (5e52b26f) |
| 15 | REQ-SDEL-010 | Задача без trace | PROV-SCEN-REQ-SDEL-010-Задача-без-trace | cag-fp/1:ecead1d671ba602c7783682ad8349e8ba6e7eb9e4e71f3a4f65844c245d35f41 | cag-fp/1:2cca23e1d09bae4535011852a3ffbac0501f12421021a9d2a774f3137714af9e | Различение задач без trace — 4.1/4.2 (REST, MCP, controller, UI). | 4.1 (5e52b26f) |

## 3. Ограничения

- Ни один сценарий не удаляется: removals = 0.
- Понижение не отменяет нормативное требование REQ-SDEL-002/003/005/006/007/
  008/010; оно снимает только обязательность exact-SHA acceptance на этом
  кандидате до реализации соответствующего adopted task.
- Понижение не является substantive authorization. Авторизацию выдаёт человек
  через authorize_required_scenario на зафиксированных координатах.
- При изменении головы кандидата, target-base или baseline авторизации
  становятся недействительными и переиздаются.
