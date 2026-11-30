# План — внешние OpenSpec changes

- [ ] 1.1 Добавить provenance-based adoption для внешнего merged MR, не ослабляя точный approval fence внутренних изменений (Sonnet; REQ-MAR-017; доказательство: интеграционные тесты на настоящем tasks.md и MR: внешний change без conversation provenance проходит на merge SHA; внутренний без точного approval остаётся заблокирован; изменение tasks.md после merge блокируется; ловушка: тест проверяет синтетическую строку вместо файла на merge commit).
