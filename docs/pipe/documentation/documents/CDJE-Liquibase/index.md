---
group: Дополнительные инструкции Deploy tools (CDJE)
info:
  cybersec_check_required: false
  visibility_zones: [full]
---

# Инструкция по миграции схемы базы данных с Liquibase

## Содержание

+ [Изменение структуры базы данных с использованием Liquibase](changing-database-using-Liquibase.md)
  + [Пример управляемого выбора скриптов модели для СУБД PostgreSQL и Oracle](oracle-postgresql.md)
  + [Пример управляемого выбора скриптов модели через Jenkins Ui. Сценарий ручного поэтапного разворачивания плеч СУБД](jenkins-choice-ui-stand-in-bd.md)
+ [JAR-файл как источник изменений для модели БД](changing-database-using-jar.md)
+ [Использования списка FailOver БД](db_list.md)
+ [Настройка SSL при выполнении скриптов миграции БД (Liquibase)](ssl-setup-liquibase.md)
+ [Операция отката Liquibase](Liquibase-rollback.md)
+ [Типовые подходы к размещению и использованию чувствительных данных БД (Hashicorp Database secrets engine)](db_engine.md)
  + [Пример организации доставки чувствительных данных из Hashicorp Database secrets engine через конфигурацию в репозитории приложения](fp_db_engine.md)
  + [Пример организации доставки чувствительных данных из HashiCorp Database Secrets Engine через конфигурацию репозитория приложения с использованием `AppRole`, объявленной в distrib.yaml](fp_db_engine_JenkinsCred.md)
  + [Расширенное отображение логов с маскировкой чувствительных данных](db_pass.md)
+ [Пример конфигурации для СУБД Сlickhouse](clickhouse.md)
+ [Использования скрипта liquibase.sh из scriptsHub как пример масштабируемое решение на стороне клиента по развертыванию модели Базы данных](./ext-point-scripts-hub-liq.md) 
  + [Выполнение утилитарной команды `clear-checksums`](./clear-checksums.md)
  + [Откат модели БД на произвольный TAG](./rollback-ext-point.md)
+ [Расширение интерфейса пользовательскими полями](cdje-custom-fields.md)
