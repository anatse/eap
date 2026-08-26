# Обновление

Обновление продукта осуществляется путем индивидуального обновления каждого из входящих в состав продукта программных компонентов.

## Изменения в системных требованиях

В данном разделе приведены изменения версий системного программного обеспечения (СПО) при переходе с версии Platform V DevOps Tools (DOT) 1.11.1 на 1.11.2.

| Наименование ПО                 | Статус    | Предыдущая версия | Новая версия |
|---------------------------------|-----------|-------------------|--------------|
| Platform V Works::SourceControl | добавлено |                   | 8.9.0 и выше |

Перечень плагинов приведен в файле [plugins.yml](resources/plugins.yml).

Перечень разрешенных методов приведен в файле [signatures.yml](resources/signatures.yml).

## Изменения в параметрах настройки

Для версии 1.11.2 программного продукта отсутствуют изменения в параметрах настройки.

| Параметр | Значение по умолчанию | Пример заполнения | Описание |
|----------|-----------------------|-------------------|----------|
|          |                       |                   |          | 

## Обновление компонента Deploy tools (CDJE)

### Шаги обновления

```{include} ../../CDJE/documentation/documents/installation-guide/update.md
:start-after: Обновление
:heading-offset: 1
:relative-docs: ..
:relative-images:
```

### Проверка обновления

Убедиться, что сборка Jenkins job завершается со статусом `SUCCESS`.

## Обновление компонента Delivery Tools (DTDS)

### Шаги обновления

```{include} ../../DTDS/documentation/documents/installation-guide/update.md
:start-after: Обновление
:heading-offset: 1
:relative-docs: ..
:relative-images:
```

### Проверка обновления

Убедиться, что сборка Jenkins job завершается со статусом `SUCCESS`.

## Обновление компонента Build tools (CIJE)

### Шаги обновления

```{include} ../../CIJE/documentation/documents/installation-guide/update.md
:start-after: Обновление
:heading-offset: 1
:relative-docs: ..
:relative-images:
```

### Проверка обновления

Убедиться, что сборка Jenkins job завершается со статусом `SUCCESS`.


## Обновление компонента AutoInstaller (AENG)

### Шаги обновления

```{include} ../../AENG/documentation/documents/installation-guide/update.md
:start-after: Обновление
:heading-offset: 1
:relative-docs: ..
:relative-images:
```

### Проверка обновления

Убедиться, что сборка Jenkins job завершается со статусом `SUCCESS`.
