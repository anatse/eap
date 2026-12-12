Stage B: операционная приёмка уже развёрнутого candidate-aware Merge Gate (Stage A, deployed 42cdf447) через реальный жизненный цикл платформы. Девять обязательных acceptance-сценариев (REQ-CAG-010) с исполняемыми verify-командами: восемь автоматических на существующих тестах Stage A, девятый — живой fixture-MR через обычный Merge Gate до acceptance-MR (без циклических зависимостей, B1). Ручная авторизация снятия обязательства — person-only authorize_required_scenario (B3). Реальные SDEL-обязательства не затрагиваются.

## Трассировка
session: afcf69c2-2ce2-44a7-b151-f46477bf2fbc
intent_version: 785d52991bf19b63ff33fe238e4762bd279604d6029d42639e625b4f60263433
spec_version: 7190391ad74046a2ddbf11bcfe41059d5899d888d2e3945062bc9ccb375b1987
authored: agent-authored
agent_run: adcdc109-6f38-4553-bcc8-2c1887750791
