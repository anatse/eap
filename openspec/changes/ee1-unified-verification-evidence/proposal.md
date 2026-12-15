# EE-1: единая проверка и доказательная приёмка (Unified Verification and Acceptance Evidence)

## Why

Замер реального кейса (MR SDEL 2.2, candidate 7aaa683a, 2026-12-13) показал: 12 обязательных
acceptance scenarios породили 12 отдельных физических исполнений, каждое — свежий pod с fresh
checkout, инициализацией PostgreSQL и полной холодной компиляцией (1m09s–7m37s), хотя те же тесты
уже были исполнены общим suite на том же exact SHA (execution 208c9781). Три пары сценариев имеют
одинаковый test binding и исполнялись дважды. Итого: 12 executions, 12 pods, 12 холодных компиляций,
**15 individual test executions, 11 distinct test identities, 4 повторных исполнения по identity**.
Метрики времени: общий suite 23m34s; acceptance executions 45m54s; холодные компиляции 42m01s;
общий календарный интервал 72m14s. Uncertainty сохраняется: индивидуальные результаты общего suite,
совместимость feature configuration и фактическое потребление CPU/memory — unknown. Полный аудит —
docs/ee/ee0-baseline-sdel-2.2.md, принятая архитектура — docs/ee/ee1-design.md (Design Acceptance
PASS, MR 5a3c6e3a, dc0b0f3c).

Дополнительно: successful acceptance evidence может формироваться при нуле исполненных тестов
(зарегистрированный дефект c06907bb), а Merge Gate и MCP дают владельцу и агенту несогласованное
состояние (дефект 21dcc54c).

## What changes

Ввести четыре раздельных класса идентичности (build / verification workload / individual result /
acceptance evidence), единый verification planner с тремя уровнями оптимизации (reuse результатов
общего suite, группировка недостающих проверок в совместимые workloads с учётом частичного
пересечения, дедупликация planned/queued/running), доверенный версонируемый structured result
manifest вместо парсинга stdout кандидата, детерминированную acceptance projection и развитие
существующего authoritative Merge Gate до объяснения по obligations. Scenario identity исключается
из ключа физического исполнения. Cross-SHA reuse вне scope. Историческая evidence неизменна.

Изменение контракта поведения: capability unified-verification-evidence, REQ-UVE-001…012.
