# DeploymentAdapter и reference service

Контракт DeploymentAdapter находится в crate adapter-contracts и задаёт общую
модель внешней deployment-операции. Потребители используют idempotency_key,
external_id, lookup по ключу, состояния queued/running/succeeded/failed/cancelled/unknown,
capabilities, fencing epoch, status/log links и фактически развёрнутые версии.

Состояние unknown является самостоятельным результатом. Платформа не может
заменить его на success или повторить trigger, пока adapter не дал безопасный
способ поиска операции.

## Fault-injection reference service

Запуск:

    REFERENCE_ADAPTER_FAULT=drop-response python3 demo/reference-deployment-adapter.py

Поддерживаются fault modes drop-response, unknown и fail. Неподдерживаемую
отмену можно проверить:

    REFERENCE_ADAPTER_CANCEL=unsupported python3 demo/reference-deployment-adapter.py

Reference service намеренно не выдаёт себя за Jenkins и не заменяет Jenkins
dogfood. Его роль — воспроизводимо проверять идемпотентность, recovery по ключу,
unknown и negotiated capabilities.
