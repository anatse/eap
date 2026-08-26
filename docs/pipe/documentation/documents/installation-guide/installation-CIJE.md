# Шаг 2 Установка компонента Build tools (обязательный)

## Последовательность действий

Ручная установка (создание Jenkins job сборки):

```{include} ../../CIJE/documentation/documents/installation-guide/installation.md
:start-after: Создание Jenkins job сборки
:relative-docs: ..
:relative-images:
```

## Проверка результата

Корректность настройки компонента Build tools (CIJE) осуществляется путем сборки приложения, параметры которого указаны в соответствующей ветке репозитория в файле _pipeline.yml_, с последующим запуском Jenkins job и публикацией в хранилище Nexus.
