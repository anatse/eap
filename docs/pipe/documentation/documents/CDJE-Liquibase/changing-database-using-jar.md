# JAR-файл как источник изменений для модели БД

В разделе [Внесение изменений в базу данных с использованием Liquibase](changing-database-using-Liquibase.md)
подробно описана структура дистрибутива и представлены типовые наборы изменений в формате XML, JSON и YAML.
Этот набор изменений является исчерпывающим.

Если продукт использует внешний SDK, который содержит набор изменений,
то для применения этих изменений требуется разобрать SDK и перенести изменения в ZIP-архив.
Однако такой подход не является оптимальным решением, и связность продукта можно улучшить.
Рассмотрим следующий пример на основе PVM-SDK (минимальная версия Liquibase, поддерживаемая этой системой, составляет
4.23):

1. В репозитории Nexus можно найти JAR-файл SDK: pvm-sdk-transport-db-scripts-6.0.5.jar.
   Он содержит набор изменений:  
   ![img.png](resources/img_1.png)

2. Далее в дистрибутиве необходимо сформировать ZIP-архив, обычно это директория package/db/pvm-sdk.zip.

   :::{warning}
   Можно дополнить уже имеющийся ZIP c changeset продукта.
   :::

   Пример ZIP-архива:
   ![img.png](resources/img_2.png)

3. В файл 0001_changelog.xml необходимо подключить SDK:

   ```xml
   <?xml version="1.0" encoding="UTF-8"?>
   <databaseChangeLog xmlns="http://www.liquibase.org/xml/ns/dbchangelog"
                      xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
                      xsi:schemaLocation="http://www.liquibase.org/xml/ns/dbchangelog
       http://www.liquibase.org/xml/ns/dbchangelog/dbchangelog-4.23.xsd">
   
       <preConditions>
           <changeLogPropertyDefined property="pvmSdkLiquibaseSchema"/>
       </preConditions>
       <include file="pvm-sdk/init/0001_changelog.xml" relativeToChangelogFile="false"/>
   </databaseChangeLog>
   ```

   :::{warning}
   Данный формат
   `<include file="pvm-sdk/init/0001_changelog.xml" relativeToChangelogFile="false"/>`
   поддерживается в новых версиях Liquibase (4.23 и выше).

   В более старых версиях возможно встретить следующую запись:
   `<include file="classpath:pvm-sdk/init/0001_changelog.xml" relativeToChangelogFile="false"/>`.
   :::

   Более подробно про формат ZIP-архива с changeset можно прочитать в [разделе](changing-database-using-Liquibase.md).

4. Также необходимо заполнить distrib.yaml или обновить текущие параметры в `dbscripts`:

   ```yaml
   dbscripts:
     - file: "package/db/pvm-sdk.zip "
       no_db_suffix: "true"
       url: "jdbc:postgresql://{{ DB_POSTGRE_HOST }}:{{ DB_POSTGRE_PORT }}/{{ DB_POSTGRE_NAME }}"
       schema: "ext"
       liq_rollback_add_raw: true
       username: "{{ POSTGRE_ADMIN }}"
       password: "{{ POSTGRE_PASS }}"
       definitions:
         - "liquibase.duplicateFileMode=WARN"
         - "schema_name=ext"
         - "pvmSdkLiquibaseSchema=sdk-schema"
         - "liquibase.databaseChangelogTableName=LIQ_DATABASECHANGELOG"
         - "liquibase.databaseChangelogLockTableName=LIQ_DATABASECHANGELOGLOCK"
   
   ```

   :::{warning}
   обязательный параметр который необходимо добавить:
   `liquibase.duplicateFileMode=WARN` данный параметр позволяет обойти двойное обновление classpath. Он доступен с
   версии
   Liquibase 4.23 и выше.
   :::

   Параметры `liquibase.databaseChangelogTableName` и `liquibase.databaseChangelogLockTableName` обязательны для версии
   Liquibase 4.17 и выше. Подробнее об этом можно прочитать в [разделе](changing-database-using-Liquibase.md).

В файле SDK, есть файл liquibase.properties. В этом файле указан параметр, который необходимо передать в Liquibase:

```properties
driver=org.postgresql.Driver
url=jdbc:postgresql://localhost:port/pvm_sdk
username=<pvm_sdk_user>
password=<pvm_sdk_password>

defaultSchemaName=pvm_sdk
changelogSchemaName=pvm_sdk
changeLogFile=init/0001_changelog.xml

pvmSdkLiquibaseSchema=pvm_sdk
```

Все параметры, кроме кастомных, будут переопределены из `dbscripts`.

Кастомный параметр `parameter.pvmSdkLiquibaseSchema=pvm_sdk`
необходимо определить в `definitions` в блоке `dbscripts`, как показано в примере выше.
