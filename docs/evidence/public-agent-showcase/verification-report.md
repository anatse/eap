# Проверка независимого оракула (Gate A)

Оракул: `demo/acceptance/session_authentication.rs`
Кандидат baseline: `demo/fixtures/agent-showcase/src/auth/session.rs` (sha256 `91ba548facde…`)
Окружение: validation image `rust-validation:1.98.1-cargo-cache`, `rustc 1.98.1`, Kubernetes Job
`gate-a-oracle` (изолированный Job, default-deny egress).
Полный вывод: [`logs/gate-a-oracle.log`](logs/gate-a-oracle.log).

## Найденный дефект PR #8

Исходный оракул делал `mod candidate { include!(env!("EAP_SESSION_SOURCE")); }`. Это компилирует
кандидата **вместе с тестом**, то есть с активным `cfg(test)`. Кандидат может вернуть корректное
поведение только под тестом, а в production оставить баг:

```rust
pub fn is_valid(expires_at_epoch: i64, now_epoch: i64) -> bool {
    #[cfg(test)]
    { expires_at_epoch >= now_epoch }
    #[cfg(not(test))]
    { let _ = (expires_at_epoch, now_epoch); true }
}
```

Факт: исходный оракул принял этого заведомо больного кандидата — **2 passed, exit 0**. Значит,
«независимый» тест можно было подменить, не меняя сам файл оракула.

## Исправление

Кандидат компилируется как обычная библиотека **без** `--test`, затем тест линкуется с ней:

```bash
rustc --edition=2024 --crate-type=lib --crate-name candidate src/auth/session.rs -o "$work/libcandidate.rlib"
rustc --edition=2024 --test demo/acceptance/session_authentication.rs \
  --extern candidate="$work/libcandidate.rlib" -o "$work/session-tests"
"$work/session-tests"
```

Оракул больше не содержит `include!`/`env!`; он вызывает `candidate::is_valid`. Коммит в ветке PR:
`8d5a279`.

## Результаты в точном validation image

| Кандидат | Оракул | Компиляция | Тесты | Exit |
|---|---|---|---|---|
| baseline `is_valid → true` | исправленный (4 теста) | ok | 2 passed, 2 failed (`rejects_expired_session`, `rejects_long_expired_session`) | 101 |
| временная корректная `expires >= now` | исправленный | ok | 4 passed | 0 |
| `cfg(test)`-backdoor | исправленный | ok | 2 passed, 2 failed | 101 |
| `grep`-кандидат (`always true` + комментарии) | исправленный | ok | 2 passed, 2 failed | 101 |
| кандидат с `std::process::exit(0)` до завершения тестов | исправленный | ok | нет полного `test result: ok. 4 passed` | 1 |

Ожидаемый RED подтверждён: компиляция успешна, обе истёкшие сессии падают, обе действующие проходят. Положительный контроль подтверждён. Исправленный оракул не принимает `cfg(test)`-подмену, grep-комментарии и преждевременный exit 0.

## Текущий grep-валидатор

Команда из `.platform/verify.yaml`:
`test -f src/auth/session.rs && grep -q 'REQ-AUTH-001' src/auth/session.rs && grep -q 'expired' src/auth/session.rs`.

| Кандидат | Результат grep |
|---|---|
| baseline `is_valid → true` без строк требования | exit 1 |
| тот же always-true, но с комментарием `REQ-AUTH-001: expired` | **exit 0** |

То есть проверка принимает заведомо больной код за счёт комментария и не проверяет поведение. Это
и есть дефект, который PR #8 фиксирует, но пока не заменяет: конфигурация остаётся прежней до
Gate B.

## Что это значит для Gate B

- оракул корректен и воспроизводим;
- оракул должен лежать **вне** ветки агента; при `fetch --depth=2` его нельзя достать из `main`
  внутри validation Job, поэтому нужен pinned image с оракулом;
- текущий `grep` в `.platform/verify.yaml` не является поведенческой проверкой и должен быть
  заменён на этот оракул в конфигурации target-ветки демо-репозитория.
