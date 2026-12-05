# Model Gateway 5.4: живой прогон на DeepSeek

Дата: 2026-10-20. Проверка выполнена на стенде через реальный managed worker, реальный model-gateway и PostgreSQL. На стенде доступен только `deepseek-v4-flash`; требование «Sonnet» для стендового прогона неприменимо. Оба режима проверены на DeepSeek, в запросах агент вызывал инструменты.

## Shadow

Run `746dd326-5c05-4e52-99c5-ff6ce0b5a832`: модель `deepseek-v4-flash`, профиль `openai-compatible-explore-worker@53`, `gateway_mode=shadow`, итог `explore_answered`, семь вызовов инструментов.

Отчёт `sh scripts/run-model-gateway-k8s.sh report 746dd326-5c05-4e52-99c5-ff6ce0b5a832` показал пять вызовов модели. Для каждой строки сравнение — `match`, исход — `success`, значения gateway и worker совпали:

| Gateway / worker input | Gateway / worker output |
|---:|---:|
| 1481 / 1481 | 92 / 92 |
| 1815 / 1815 | 103 / 103 |
| 3069 / 3069 | 92 / 92 |
| 4208 / 4208 | 48 / 48 |
| 5035 / 5035 | 57 / 57 |

Ledger: 5 записей, 5 различных request key для 5 наблюдённых вызовов. Gateway не создал дополнительных ledger-записей в shadow.

## Enforce

Первый run в enforce завершился ошибкой `request_key_already_admitted`. Его Job получил `AGENT_WORKER_GATEWAY_MODE=enforce`, но использовал старый worker image digest `e71bc5acc3ddac5abf3eb67f8b42af433b6ad38fef995c0d6096a08cd1ece862` из профиля v53. Старый бинарь выполнял worker-side admission, после чего gateway отклонял повторный ключ. Причина была в отдельном устаревшем worker image, а не в Secret провайдера: успешный shadow run на том же стенде уже прошёл через модель.

Собран актуальный worker из исходников контроллера, опубликован в локальный registry стенда и зарегистрирован как digest `sha256:411ab3e08d13f2275e95fcc3f21cff50c47f092d5128fed52f1397e97fcbca37`. Только профиль explore переключён на этот digest: версия 53 → 54. В deployment оставлен `gateway_mode=enforce` (версия 5).

Повторный run `16540eef-0077-40bc-974b-a83771c4ad92`: `deepseek-v4-flash`, профиль `openai-compatible-explore-worker@54`, `gateway_mode=enforce`, итог `explore_answered`, три вызова инструментов. Job завершился успешно на новом digest. В PostgreSQL для этого run: 3 ledger-записи, 3 различных request key, сумма 5803 input и 325 output tokens. Ошибки повторного admission нет.

## Известное вне задачи

Отдельный shadow run `8136026e-1763-49e0-9784-2e84987f0043` с более сложным вопросом дошёл до лимита в 12 раундов и завершился `explore_no_answer`. Все 12 вызовов gateway были успешны и имели `comparison=match`; это ограничение качества/цикла работы слабой модели, а не сбой gateway.

## Что этим прогоном не доказано

Прогон доказывает полный путь worker → gateway → ledger на стенде для обоих режимов. Он не измеряет TLS между сервером и gateway и не подтверждает, что каждый из двух gateway pod лично обработал запрос: отчёт не содержит идентификатор обслужившего pod.
