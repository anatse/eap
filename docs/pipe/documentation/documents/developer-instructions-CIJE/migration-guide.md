# Миграция на текущую версию

Миграция на текущую версию (с версии 1.3) заключается в изменении pipeline.yml:
1. Актуализировать секцию [fp](../developer-instructions-CIJE/configuration.md#конфигурирование-блока-fp).
2. Актуализировать секцию [maven](../developer-instructions-CIJE/configuration.md#настройка-инструментов-сборки) - параметр `use_for_deploy` более не актуален и его следует удалить.
3. Создать секцию [distribution](../developer-instructions-CIJE/configuration.md#настройка-блока-distribution) - настройки берутся из nexus_<...>.
4. Создать секцию [qgm](../developer-instructions-CIJE/configuration.md#заполнение-раздела-qgm) - настройки берутся из `nexus_<...>`.
5. Удалить секцию `nexus_<...>`.
6. Удалить секцию `nexus`.
7. Перенести component_code в секцию `fp`.

Также, если собирается составной дистрибутив:
* убрать из `pipeline.yml` параметры `artifact_type`, `config_kind`, `binaries_version`
* выполнить настройки в соответствии с разделом [Сборка составного дистрибутива](../developer-instructions-CIJE/instructions.md#сборка-составного-дистрибутива)
