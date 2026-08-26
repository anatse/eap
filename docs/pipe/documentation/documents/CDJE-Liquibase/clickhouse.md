# Пример конфигурации для СУБД Сlickhouse 

Интеграция с Liquibase не реализована в официальных репозиториях ClickHouse. Однако совместное использование возможно через сторонние решения.
Например, плагин `liquibase-clickhouse`, доступный в репозитории: https://github.com/GoodforGod/liquibase-clickhouse.

:::{attention}
Сторонний плагин `liquibase-clickhouse` не поддерживается официально, может содержать ошибки или ограничения, а также требует ручной настройки и тестирования.
:::

Альтернативы для миграций в ClickHouse:
- Flyway: Поддержка через JDBC-драйвер (версии не ниже 0.7.0).
- SQL-скрипты: Ручное управление миграциями через файлы SQL.
- ClickHouse-клиент: Использование `clickhouse-client` для выполнения скриптов.

## Применение плагина `liquibase-clickhouse`

Требования:
- Liquibase версии 4.29.0 и выше.
- Драйвер ClickHouse JDBC версии 0.7.0 и выше. 

### Пример конфигурации дистрибутива

Файл **distrib.yaml** содержит настройки для выполнения миграций:

```yaml
dbscripts:
   - file: "package/db/db.zip"
     url: "{{ lookup('vars', 'jdbc.db.url') }}"
     schema: "<Прикладная схема>"
     username: "{{ lookup('vars', 'jdbc.db.user') }}"
     password: "{{ lookup('vars', 'jdbc.db.password') }}"
     definitions:
      - "liquibase.driver=com.clickhouse.jdbc.ClickHouseDriver"
      - "liquibase.databaseChangelogTableName={{ database_change_log_custom | default('LIQ_DATABASECHANGELOG') }}"
      - "liquibase.databaseChangelogLockTableName={{ database_change_log_lock_custom | dafault('LIQ_DATABASECHANGELOGLOCK') }}"
```

:::{attention}
В разделе `definitions` обязательно укажите параметр: `liquibase.driver=com.clickhouse.jdbc.ClickHouseDriver`.

Параметры необходимые для версии Liquibase 4.29.0+ (подробнее об этих параметрах можно узнать в разделе ["Изменение структуры базы данных с использованием Liquibase"](./changing-database-using-Liquibase.md)):
```yaml 
definitions:
  - "liquibase.databaseChangelogTableName={{ database_change_log_custom | default('LIQ_DATABASECHANGELOG') }}"
  - "liquibase.databaseChangelogLockTableName={{ database_change_log_lock_custom | dafault('LIQ_DATABASECHANGELOGLOCK') }}"
```
:::

### Дополнительные зависимости

Для корректной работы добавьте следующие зависимости в архив со скриптами:

1. Основные библиотеки Liquibase:
```xml
<dependencies>
    <dependency>
        <groupId>com.opencsv</groupId>
        <artifactId>opencsv</artifactId>
        <version>5.9</version>
    </dependency>
    <dependency>
        <groupId>org.yaml</groupId>
        <artifactId>snakeyaml</artifactId>
        <version>2.2</version>
    </dependency>
    <dependency>
        <groupId>commons-io</groupId>
        <artifactId>commons-io</artifactId>
        <version>2.16.1</version>
    </dependency>
    <dependency>
        <groupId>org.apache.commons</groupId>
        <artifactId>commons-collections4</artifactId>
        <version>4.4</version>
    </dependency>
    <dependency>
        <groupId>org.apache.commons</groupId>
        <artifactId>commons-text</artifactId>
        <version>1.12.0</version>
    </dependency>
    <dependency>
        <groupId>org.apache.commons</groupId>
        <artifactId>commons-lang3</artifactId>
        <version>3.14.0</version>
    </dependency>
</dependencies>
```

2. JDBC-драйвер ClickHouse:
```xml
<dependencies>
    <dependency>
        <groupId>com.clickhouse</groupId>
        <artifactId>clickhouse-jdbc</artifactId>
        <version>0.7.2</version>
        <!-- use uber jar with all dependencies included, change classifier to http for smaller jar -->
        <classifier>shaded-all</classifier>
    </dependency>
    <dependency>
        <groupId>org.slf4j</groupId>
        <artifactId>slf4j-api</artifactId>
        <version>2.0.16</version>
    </dependency>
</dependencies>
```

3. Плагин `liquibase-clickhouse`:
```xml
<dependencies>
    <dependency>
      <groupId>io.goodforgod</groupId>
      <artifactId>liquibase-clickhouse</artifactId>
      <version>0.8.0</version>
    </dependency>
    <dependency>
        <groupId>com.typesafe</groupId>
        <artifactId>config</artifactId>
        <version>1.4.3</version>
    </dependency>
</dependencies>
```

## Пример структуры архива

![img.png](./resources/clickhouse-distr.png)


:::{attention}
Не используйте автоматическую генерацию SQL от Liquibase для ClickHouse.
Для ClickHouse рекомендуется использовать явные `<sql>` в миграционных файлах.
:::

## Полезные ссылки

[Документация ClickHouse JDBC](https://clickhouse.com/docs/integrations/language-clients/java/jdbc?v=v07x)
[Репозиторий плагин liquibase-clickhouse](https://github.com/GoodforGod/liquibase-clickhouse)