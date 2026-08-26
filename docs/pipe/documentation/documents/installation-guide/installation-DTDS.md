# Шаг 3 Установка компонента Delivery Tools (обязательный)

## Последовательность действий

Загрузка репозиториев. Выполняется стандартными средствами Git.

Ручная установка (создание Jenkins job сборки):

```{include} ../../DTDS/documentation/documents/installation-guide/installation.md
:start-after: Создание Jenkins job сборки
:relative-docs: ..
:relative-images:
```

## Проверка результата

Для проверки работоспособности программного компонента DTDS необходимо после создания четырех экземпляров Jenkins job (Solution Packer, Solution Publisher, Solution Merger, Solution Unpacker) произвести их первичный запуск.
Критерием работоспособности для каждой Jenkins job будет являться результат первичной сборки `SUCCESS`.
