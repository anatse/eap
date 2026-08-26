---
group: Дополнительные инструкции Deploy tools (CDJE)
info:
  cybersec_check_required: false
  visibility_zones: [full]
---

# Инструкция по настройке точек расширения (модулей)
 
Точки расширения (модули) — механизм, который позволяет производить запуск произвольного Bash-кода, Ansible role, и копирования
произвольного файла на хост в рамках запуска основного сценария CDJE.

## Содержание

+ [1. Администрирование точек расширения](init-ext-point.md)
  + [1.1. Миграция точек расширения на стенд](ext-point-migrate.md)
  + [1.2. Настройка в environment.json](ext-point-env-json.md)
  + [1.3. Маркеры для запуска точек расширения](ext-point-markers.md)
  + [1.4. Использование group_vars и отложенная шаблонизация](ext-point-group-vars.md)
+ [2. Использование шаблонизации при конфигурировании точек расширения](template-ext-point.md)
+ [3. Разработка модулей для компонента Deploy tools (CDJE)](develop-ext-point.md)
+ [4. Примеры точек расширения](ext-point-examples.md)
  + [4.1. Поддержка выгрузки конфигурации на VM](ext-point-examples/ext-point-sowa.md)
  + [4.2. Прерывание сценария компонента Deploy tools (CDJE) модулем](ext-point-examples/ext-point-throw.md)
  + [4.3. Выполнение утилитарной команды `clear-checksums`](ext-point-examples/ext-point-clear-checksums.md)
  + [4.4. Выполнение отката модели БД на произвольный TAG](ext-point-examples/ext-point-rollback-ext-point.md)
  + [4.5. Управление процессом развертывания Helm-чартов в Kubernetes/OpenShift](ext-point-examples/k8s-helm-extension-point.md)
  + [4.6. Использования скрипта liquibase.sh из ScriptsHub как пример масштабируемого решения на стороне клиента по развертыванию модели базы данных](ext-point-examples/ext-point-db-update.md)
+ [5. Конфигурация точки расширения **rollout.yaml**](k8s-rollout-extension-point.md)
+ [6. Расширение интерфейса пользовательскими полями](cdje-custom-fields.md)

 
