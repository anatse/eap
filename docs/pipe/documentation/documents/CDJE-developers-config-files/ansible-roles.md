# Описание ролей Ansible

Роли в Ansible используются для логического разделения сценария. Они имеют строгий синтаксис и файловую структуру. Таким
образом, конфигурация становится более упорядоченной и понятной для дальнейшей поддержки. Ниже приведен перечень ролей
Ansible, используемых в продукте Platform V DevOps Tools (DOT).

| Роль                                 | Описание                                                                                  |
|--------------------------------------|-------------------------------------------------------------------------------------------|
| common_tasks                         | Общие функции для ролей                                                                   |
| common_tasks_security                | Общие функции для ролей secure-like                                                       |
| connection_test                      | Проверка доступности хостов                                                               |
| custom-elasticsearch                 | Миграция настроек кластера Elasticsearch                                                  |
| fp-conf-check                        | PreCheck настроек стенда и дистрибутива приложения                                        |
| job-log-copy                         | Копирование лога выполнения job на удаленный сервер                                       |
| job-log-copy_fast                    | Копирование лога выполнения job на удаленный сервер                                       |
| kafka-alter-topic                    | Изменение параметров топиков кластера Kafka                                               |
| kafka-delete-topic-final-stage       | Удаление топиков из кластера Kafka                                                        |
| kafka-delete-topic-gather-stage      | Проверка наличия топиков из конфигурационных файлов с топиками из кластера Kafka                          |
| kafka-list-topic                     | Просмотр всех топиков из кластера Kafka                                                   |
| kafka-restore-gather-stage           | Построение пересечения по backup Kafka                                                    |
| kafka-restore-reconfigure-stage      | Построение пересечения по backup Kafka                                                    |
| kafka-update-fp                      | Создание/обновление объектов Kafka                                                        |
| kafka-view-backups                   | Просмотр текущих backup Kafka                                                             |
| kafka-view-properties                | Просмотр файлов конфигурации Kafka                                                        |
| mount_nfs_share                      | Монтирование ресурсов NFS                                                                 |
| mount_nfs_share_fast                 | Монтирование ресурсов NFS                                                                 |
| nginx-app-install                    | Установка PL-компонентов приложений                                                       |
| nginx-app-start                      | Старт сервиса Nginx                                                                       |
| nginx-app-start_fast                 | Старт сервиса Nginx                                                                       |
| nginx-app-stop                       | Остановка сервиса Nginx                                                                   |
| nginx-app-stop_fast                  | Остановка сервиса Nginx                                                                   |
| nginx-app-update-conf                | Обновление конфигурации сервиса Nginx                                                     |
| nginx-app-update-conf_fast           | Обновление конфигурации сервиса Nginx                                                     |
| nginx-conf-reload                    | Перезагрузка конфигурации сервиса Nginx                                                   |
| nginx-conf-reload_fast               | Перезагрузка конфигурации сервиса Nginx                                                   |
| nginx-copy-static                    | Копирование статики Nginx                                                                 |
| nginx-eag-upload                     | Обновление данных в реестре сервисов для внешнего шлюза                                   |
| nginx-iag-install                    | Установка сервиса nginx-iag (внутренний API Gateway)                                      |
| nginx-iag-reload                     | Перезагрузка конфигурации сервиса nginx-iag (внутренний API Gateway)                      |
| nginx-iag-start                      | Старт сервиса nginx-iag (внутренний API Gateway)                                          |
| nginx-iag-stop                       | Остановка сервиса nginx-iag (внутренний API Gateway)                                      |
| nginx-iag-uninstall                  | Удаление сервиса nginx-iag (внутренний API Gateway)                                       |
| nginx-iag-update-conf                | Обновление конфигурационных файлов сервиса nginx-iag (внутренний API Gateway)             |
| nginx-iag-upgrade                    | Обновление версии сервиса nginx-iag (внутренний API Gateway)                              |
| nginx-original-only                  | Установка PL-компонентов приложений                                                       |
| nginx-spo-initializator              | Обновление версии сервиса nginx-iag (внутренний API Gateway)                              |
| official-elasticsearch               | Развертывание Elasticsearch-стека                                                         |
| report-sql                           | Генерация отчета по SQL скриптам                                                          |
| role-default                         | Заглушка                                                                                  |
| rsyslog-install                      | Установка сервиса rsyslog (перенаправление логирования)                                   |
| rsyslog-restart                      | Перезагрузка сервиса rsyslog (перенаправление логирования)                                |
| rsyslog-start                        | Старт сервиса rsyslog (перенаправление логирования)                                       |
| rsyslog-stop                         | Остановка сервиса rsyslog (перенаправление логирования)                                   |
| rsyslog-uninstall                    | Удаление сервиса rsyslog (перенаправление логирования)                                    |
| rsyslog-update-conf                  | Обновление конфигурационных файлов сервиса rsyslog (перенаправление логирования)          |
| rsyslog-upgrade                      | Обновление версии сервиса rsyslog (перенаправление логирования)                           |
| scripts-terminate                    | Принудительная остановка задач развертывания на WebSphere AS                              |
| scripts_terminate_fast               | Принудительная остановка задач развертывания на WebSphere AS                              |
| service-gw-in-backup-conf            | Backup конфигурационных файлов сервиса (внутренний API Gateway)                           |
| service-gw-in-fp-conf-delete         | Удаление CONF nginx-iag файлов                                                            |
| service-gw-in-fp-conf-delete_fast    | Удаление CONF nginx-iag файлов                                                            |
| service-gw-in-install                | Установка сервиса (внутренний API Gateway)                                                |
| service-gw-in-reload                 | Перезагрузка конфигурации сервиса (внутренний API Gateway)                                |
| service-gw-in-restore-conf           | Восстановление конфигурационных файлов сервиса (внутренний API Gateway)                   |
| service-gw-in-start                  | Старт сервиса (внутренний API Gateway)                                                    |
| service-gw-in-stop                   | Остановка сервиса (внутренний API Gateway)                                                |
| service-gw-in-tls-copy               | Копирование TLS сертификатов на группу серверов nginx-iag                                 |
| service-gw-in-uninstall              | Удаление сервиса (внутренний API Gateway)                                                 |
| service-gw-in-update-conf            | Обновление конфигурационных файлов сервиса (внутренний API Gateway)                       |
| service-gw-in-upgrade                | Обновление версии сервиса (внутренний API Gateway)                                        |
| service_elastic_config               | Конфигурация кластера Elasticsearch                                                       |
| service_elastic_detach               | Узел Elasticsearch detach                                                                 |
| service_elastic_ini                  | Инициализация Elasticsearch                                                               |
| service_elastic_kibana               | Настройка Kibana Elasticsearch                                                            |
| service_elastic_manage_users         | Настройка пользователей Elasticsearch                                                     |
| service_elastic_plugin               | Плагин Elasticsearch                                                                      |
| service_elastic_security             | Добавление в хранилище ключей паролей; раскладка сертификатов; настройка безопасности             |
| service_elastic_start                | Запуск кластера Elasticsearch                                                             |
| service_elastic_stop                 | Остановка кластера Elasticsearch                                                          |
| service_logstash_config              | Конфигурация кластера Logstash                                                            |
| service_logstash_start               | Запуск кластера Logstash                                                                  |
| service_logstash_stop                | Остановка кластера Logstash                                                               |
| version-snapshot-search              | Проверка наличия снепшот-модулей в дистрибутиве приложения                              |
| vm-del_res                           | Удаление ресурсов на VM                                                                   |
| vm-deploy                            | Установка приложения на VM                                                                |
| vm-init                              | Установка приложения на VM                                                                |
| was-all                              | Развертывание WAS в режиме быстрого развертывания                                         |
| was-backup-profiles                  | Создание резервной копии профилей WebSphere AS                                            |
| was-clear-temp                       | Удаление временных файлов WebSphere AS                                                    |
| was-create-profiles                  | Создание новых профилей WebSphere AS                                                      |
| was-delete-lock-file_fast            | Удалить lock-файлы                                                                        |
| was-fpi-common                       | Настройка общих параметров WebSphere AS                                                   |
| was-fpi-common-all                   | Настройка общих параметров WebSphere AS                                                   |
| was-fpi-common-all_fast              | Настройка общих параметров WebSphere AS                                                   |
| was-fpi-deploy                       | Установка BH-компонентов приложений на WebSphere AS                                       |
| was-fpi-install                      | Настройка ресурсов приложений на WebSphere AS                                             |
| was-fpi-util-admin_role              | Настройка административных ролей WebSphere AS                                             |
| was-fpi-util-admin_role_fast         | Настройка административных ролей WebSphere AS                                             |
| was-fpi-util-all                     | Настройка общих параметров WebSphere AS                                                   |
| was-fpi-util-ccdt_copy               | Генерация файла с записями CCDT                                                           |
| was-fpi-util-ccdt_copy_fast          | Генерация файла с записями CCDT                                                           |
| was-fpi-util-copy_files              | Копирование файлов на WebSphere AS                                                        |
| was-fpi-util-copy_files_fast         | Копирование файлов на WebSphere AS                                                        |
| was-fpi-util-del_res                 | Удаление ресурсов WebSphere AS                                                            |
| was-fpi-util-del_res_fast            | Удаление ресурсов WebSphere AS                                                            |
| was-fpi-util-jaas_gen                | Генерация ключей для JAAS                                                                 |
| was-fpi-util-jaas_gen_fast           | Генерация ключей для JAAS                                                                 |
| was-fpi-util-ldap2                   | Настройка LDAP на WebSphere AS                                                            |
| was-fpi-util-ldap2_fast              | Настройка LDAP на WebSphere AS                                                            |
| was-fpi-util-ltpa_config             | Настройка LTPA хранилища WebSphere AS                                                     |
| was-fpi-util-ltpa_config_fast        | Настройка LTPA хранилища WebSphere AS                                                     |
| was-fpi-util-ltpa_export_keys        | Экспорт LTPA ключей WebSphere AS                                                          |
| was-fpi-util-ltpa_export_keys_fast   | Экспорт LTPA ключей WebSphere AS                                                          |
| was-fpi-util-ltpa_generate_keys      | Генерация LTPA ключей                                                                     |
| was-fpi-util-ltpa_generate_keys_fast | Генерация LTPA ключей                                                                     |
| was-fpi-util-ltpa_import_keys        | Импорт LTPA ключей в WebSphere AS                                                         |
| was-fpi-util-ltpa_import_keys_fast   | Импорт LTPA ключей в WebSphere AS                                                         |
| was-fpi-util-modify_wmqcf            | Обновление конфигурации WebSphere MQ                                                      |
| was-fpi-util-modify_wmqcf_fast       | Обновление конфигурации WebSphere MQ                                                      |
| was-fpi-util-ssl                     | Настройка SSL WebSphere AS                                                                |
| was-fpi-util-ssl_fast                | Настройка SSL WebSphere AS                                                                |
| was-fpi-xs-grid-deploy               | Установка XS grid на WebSphere XS                                                         |
| was-manage-sdk                       | Переключение версии Java на WebSphere                                                     |
| was-manage-sdk_fast                  | Переключение версии Java на WebSphere                                                     |
| was-run-smokes                       | Запуск smoke тестов                                                                       |
| was-start-cluster                    | Запуск сервера WebSphere AS                                                               |
| was-start-cluster_fast               | Запуск сервера WebSphere AS                                                               |
| was-stop-cluster                     | Остановка сервера WebSphere AS                                                            |
| was-stop-cluster_fast                | Остановка сервера WebSphere AS                                                            |
| was-sup2-config                      | Загрузка файла конфигурации на узлы WAS                                                   |
| wfly-fpi-install                     | Настройка ресурсов приложений на WildFly AS                                               |
| wmq-config-modify                    | Изменение параметров объектов MQ                                                          |
| wmq-config-modify_fast               | Изменение параметров объектов MQ                                                          |
| wmq-config_fast                      | Настройка WebSphere MQ                                                                    |
| wmq-create-objects                   | Создание каналов и listener с произвольными параметрами                                   |
| wmq-remove-mqm                       | Вывод и удаление менеджеров очередей                                                      |
| wmq-restart-mqm                      | Перезапуск менеджеров очередей                                                            |
| wmq-restart-mqm_fast                 | Перезапуск менеджеров очередей                                                            |
| wmq-update-fp-inner-seg              | Создание/обновление объектов WebSphere MQ для секторов                                    |
| any-apps-deploy                      | Установка приложения на VM                                                                |
| kafka-config                         | Конфигурация кластера Kafka                                                               |
| liquibase-sql-update                 | Запуск Liquibase-скриптов                                                                 |
| nginx-iag-deploy                     | Установка PL-компонентов приложений на группу серверов nginx-iag (внутренний API Gateway) |
| wmq-config                           | Настройка WebSphere MQ                                                                    |
| wmq-update-fp                        | Создание/обновление объектов WebSphere MQ                                                 |
