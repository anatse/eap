# Изменение структуры базы данных с использованием Liquibase

## 1. Организация скриптов

Для внесения изменений в БД с использованием Liquibase необходимо:
+ Отредактировать настройки сценария этапа `DB_UPDATE` в файле дистрибутива **conf/distrib.yml**.
+ Создать ZIP-архив, содержащий:
  + Утилиту Liquibase (liquibase*.jar)
  + JDBC-драйверы (*jdbc*.jar)
  + Файлы миграций (changelog)

### 1.1 Настройки в conf/distrib.yml

Конфигурация для `DB_UPDATE` задается в секции **dbscripts**. Пример:

```yaml
# Список архивов БД для SQL update
dbscripts:
   - file: "<Путь к ZIP-архиву>"
     url: "<URI подключения к БД>"
     schema: "<Схема БД>"
     username: "<Логин от роли БД>"
     password: "<Пароль от роли БД>"
     no_db_suffix: <true/false> # опциональный параметр  
     dirs_include: # опциональный параметр  
       - "D-PIR_28-00.000.001"
     definitions: # опциональный параметр
       - "postgre_suffix={{ <параметр JAVA_OPTS >}}"
```

:::{attention}
Блок **package/conf/distrib.yml** (секция `dbscripts`) шаблонизируется с ограничениями, так как в нем есть чувствительные
данные в виде логина и пароля.  
В связи с этим файл участвует не во всех механизмах шаблонизации.  
**dbscripts[n].url** — в URL могут использоваться только переменные, содержащиеся в **conf/config/parameters/*.conf** файлах с
именем *url*.  
`DB_UPDATE` ограниченное количество файлов, участвующих в шаблонизации:
 - common.conf.yaml
 - custom_property.conf.yaml
 - _globalJDBC.conf
 - ssl.conf (начиная с версии Platform V DevOps Tools (DOT) 1.7.12)
:::

#### 1.1.1 Параметр `no_db_suffix`

Контролирует автоматическое добавление суффиксов к имени схемы:
- **true**: Используется указанное имя схемы без модификаций
- **false**: Добавляет суффиксы из `DB_SCHEMA_SUFFIX` или `BLOCK_ID` (значение по умолчанию)

Логика формирования суффиксов из `DB_SCHEMA_SUFFIX` или `BLOCK_ID`:
- Приоритет: `DB_SCHEMA_SUFFIX` > `BLOCK_ID`.
- Если `DB_SCHEMA_SUFFIX` не задан, но `BLOCK_ID` задан, суффикс формируется по правилу `_${BLOCK_ID}`.
- Значение `DB_SCHEMA_SUFFIX` "_" явно отключает добавление суффикса.
- Если задан `DB_SCHEMA_SUFFIX`, а имя схемы задано в нижнем регистре, то `DB_SCHEMA_SUFFIX` будет тоже в нижнем регистре. 

#### 1.1.2 Параметр `definitions`

Передает системные свойства в Liquibase. Пример использования:

```yaml
dbscripts:
    ...
    definitions:
      - "postgre_suffix={{ VARS }}"
```

При вызове Liquibase `definitions` преобразуется в параметры командной строки `-D: -Dpostgre_suffix={{ VARS }}`.

С помощью данного параметра можно тонко настраивать Liquibase и транслировать пользовательские параметры в скрипты миграции.

:::{attention}
Liquibase, как и многие популярные решения на базе Java, поддерживает собственные параметры командной строки.   

Например:

`-Dliquibase.databaseChangelogTableName, -Dliquibase.databaseChangelogLockTableName`

Рекомендуется не использовать в пользовательских параметрах зарезервированные имена, начинающиеся с `liquibase.*`. 

Например, параметр `liquibase.block.dbSuffix`:

```yaml
dbscripts:
    ...
    definitions:
      - "liquibase.block.dbSuffix={{ VARS }}"
```

Следует заменить на параметр `postgre_suffix`:   

```yaml
dbscripts:
    ...
    definitions:
      - "postgre_suffix={{ VARS }}"
```
:::

`definitions` также позволяет передавать стендозависимые параметры в исполняемые скрипты:

```yaml
dbscripts:
...
    definitions:
      - "tablespace_t={{ lookup('custom_vars', 'jdbs.db.definitions.tablespace_t') | default('service_t') }}"
      - "tablespace_i={{ lookup('custom_vars', 'jdbs.db.definitions.tablespace_i') | default('service_i') }}"
      - "tablespace_l={{ lookup('custom_vars', 'jdbs.db.definitions.tablespace_l') | default('service_l') }}"
      - "schema={{ lookup('custom_vars', 'jdbs.db.schema') | default('ext') }}"
```

Пример использования `definitions` в **changelog.xml**:

```xml
<?xml version="1.1" encoding="UTF-8" standalone="no"?>
<databaseChangeLog xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
                   xmlns="http://www.liquibase.org/xml/ns/dbchangelog"
                   xsi:schemaLocation="http://www.liquibase.org/xml/ns/dbchangelog
                                       http://www.liquibase.org/xml/ns/dbchangelog/dbchangelog-3.5.xsd">
    <preConditions>
        <changeLogPropertyDefined property="tablespace_t"/>
        <changeLogPropertyDefined property="tablespace_i"/>
        <changeLogPropertyDefined property="tablespace_l"/>
    </preConditions>

    <include file="dbms-properties.xml" relativeToChangelogFile="true"/>
    <include file="changelog.xml" relativeToChangelogFile="true"/>
</databaseChangeLog>
```

:::{attention}
`changeLogPropertyDefined` — тег в системе Liquibase, который проверяет наличие заданного атрибута журнала изменений. Если значение не совпадает с заданным, возникает ошибка.
Данный подход является хорошей практикой, если необходимо валидировать полученные значения.
:::


В файле **dbms-properties.xml** обратимся к переменной `schema`:

```xml
<property dbms="h2" name="schemaname" value="${schema}"/>
```

В файле **changelog.xml** обратимся к переменной `tablespace_t`: 

```xml
<databaseChangeLog xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
                   xmlns="http://www.liquibase.org/xml/ns/dbchangelog"
                   xsi:schemaLocation="http://www.liquibase.org/xml/ns/dbchangelog
                                       http://www.liquibase.org/xml/ns/dbchangelog/dbchangelog-3.5.xsd"
                   logicalFilePath="init/d_se_decisiontablecolumn.xml">
    <changeSet author="PRICING_SERVICES" id="1625822785268-4">
        <preConditions onFail="MARK_RAN">
            <not>
                <tableExists tableName="d_se_decisiontablecolumn"/>
            </not>
        </preConditions>
        <createTable tableName="D_SE_DECISIONTABLECOLUMN" tablespace="${tablespace_t}">
            <column name="OBJECT_ID" type="VARCHAR2(254 BYTE)">
                <constraints nullable="false"/>
            </column>
            <column name="COMMENT_" type="VARCHAR2(4000 BYTE)"/>
            <column name="DATATYPE" type="VARCHAR2(254 BYTE)">
                <constraints nullable="false"/>
            </column>
            <column name="DIRECTION" type="VARCHAR2(254 BYTE)">
                <constraints nullable="false"/>
            </column>
            <column name="DISPLAYNAME" type="VARCHAR2(254 BYTE)"/>
            <column name="DSLCODE" type="VARCHAR2(254 BYTE)">
                <constraints nullable="false"/>
            </column>
            <column name="USELISTTYPE" type="VARCHAR2(254 BYTE)">
                <constraints nullable="false"/>
            </column>
            <column name="VALIDRANGE" type="VARCHAR2(254 BYTE)"/>
            <column name="DECISIONTABLE_ID" type="VARCHAR2(254 BYTE)">
                <constraints nullable="false"/>
            </column>
        </createTable>
    </changeSet>
</databaseChangeLog>
```

:::{attention}
Обратите внимание, что файл **liquibase.properties** будет удален во время развертывания. 
Все properties необходимо указать в параметре `definitions`. 
:::

#### 1.1.3 Параметр dirs_include

Если в составе одного ZIP-архива находится несколько каталогов с файлами **xxxx_changelog.xml_**, то необходимо дополнительно указать порядок запуска скриптов в параметре `dirs_include`:

```yaml
dbscripts:
...
     dirs_include:
       - "D-PIR_28-00.000.001"
       - "D-PIR_28-00.000.002"
```

#### 1.1.4 Настройки в секции `dbscripts` c разветвлением в файле conf/distrib.yml

Секцию `dbscripts` можно дополнить элементами управления, позволяющими администратору среды выбирать необходимый сценарий развертывания БД.
Такая гибкость достигается благодаря использованию конструкции Jinja2.

[Пример управляемого выбора скриптов модели для СУБД Postgresql и Oracle](oracle-postgresql.md)

[Пример управляемого выбора скриптов модели через Jenkins UI. Сценарий ручного поэтапного разворачивания плеч СУБД](jenkins-choice-ui-stand-in-bd.md)

### 1.2 Формирование ZIP-архива с утилитой Liquibase, драйверов и файлами изменений БД ****_changelog.xml

В корне архива должны быть расположены:
* Утилита Liquibase:

   Названия файлов для Liquibase должны соответствовать следующей маске: `liquibase*.jar`.

   ```{attention}
   Минимальная рекомендованная версия Liquibase 4.23.2.
   ```

* `jdbc` драйвера:

   Названия файлов для драйверов должны соответствовать маске `*.jar`, при этом опционально допускаются любые файлы `*.jar`, которые могут быть переданы в `classpath`.

* `****_changelog.(xml|json|yaml)` файлы изменений БД:

   Данный файл описывает все операции, которые необходимо выполнить над базой данных. Файл находится в корне ZIP-архива и обязательно должен иметь название: `0001_changelog.(xml|json|yaml)`.

   Пример содержимого для **_0001_changelog.xml_**:

    ```xml
    <?xml version="1.0" encoding="UTF-8"?>
    <databaseChangeLog logicalFilePath="path-independent"
                       xmlns="http://www.liquibase.org/xml/ns/dbchangelog"
                       xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
                       xsi:schemaLocation="http://www.liquibase.org/xml/ns/dbchangelog http://www.liquibase.org/xml/ns/dbchangelog/dbchangelog-3.5.xsd">
    
        <include file="properties_block.xml" relativeToChangelogFile="true"/>
        <include file="sql/0001_ddl_initial_steps_UFSSECURITY_PIR_2018_1.sql" relativeToChangelogFile="true"/>
    
    </databaseChangeLog>
    ```

   Пример содержимого для **_0001_changelog.json_**:

   ```json
        {
          "databaseChangeLog": [
            {
              "preConditions": [
                {
                  "runningAs": {
                    "username": "liquibase"
                  }
                }
              ]
            },
            {
              "changeSet": {
                "id": "1",
                "author": "nvoxland",
                "changes": [
                  {
                    "createTable": {
                      "tableName": "person",
                      "columns": [
                        {
                          "column": {
                            "name": "id",
                            "type": "int",
                            "autoIncrement": true,
                            "constraints": {
                              "primaryKey": true,
                              "nullable": false
                            }
                          }
                        },
                        {
                          "column": {
                            "name": "firstname",
                            "type": "varchar(50)"
                          }
                        },
                        {
                          "column": {
                            "name": "lastname",
                            "type": "varchar(50)",
                            "constraints": {
                              "nullable": false
                            }
                          }
                        },
                        {
                          "column": {
                            "name": "state",
                            "type": "char(2)"
                          }
                        }
                      ]
                    }
                  }
                ]
              }
            }
          ]
        }
   ```

   Пример содержимого для **_0001_changelog.yaml_**:
  
 :::{attention}
      Чтобы использовать файлы на основе YAML, необходимо включить **snakeyaml*jar** в ZIP-архив c утилитой Liquibase.
      Версию **snakeyaml** необходимо выбирать в зависимости от используемой версии утилиты Liquibase.
      Например, для версии Liquibase 4.23.2:

   ```xml
   <dependency>
     <groupId>org.yaml</groupId>
     <artifactId>snakeyaml</artifactId>
     <version>2.0</version>
     <scope>compile</scope>
   </dependency>
   ```
   :::

   ```yaml 
   databaseChangeLog:
   - preConditions:
       - runningAs:
           username:  liquibase
   - changeSet:
         id:  1
         author:  your.name
         labels: example-label
         context: example-context
         comment: example-comment
         changes:
          - createTable:
               tableName:  person
               columns:
                 - column:
                     name:  id
                     type:  int
                     autoIncrement:  true
                     constraints:
                       primaryKey:  true
                       nullable:  false
                 - column:
                     name:  name
                     type:  varchar(50)
                     constraints:
                       nullable:  false
                 - column:
                     name:  address1
                     type:  varchar(50)
                 - column:
                     name:  address2
                     type:  varchar(50)
                 - column:
                     name:  city
                     type:  varchar(30)
   ```

Пример наименования и размещения файлов и каталогов:

![](./resources/img_3.png)

:::{attention}
Папку **db-28.0.0** (имя папки указано в качестве примера) необходимо заархивировать в ZIP-архив (**db-28.0.0.zip**) и разместить в корне директории `/package/db/`.

При наличии нескольких архивов со скриптами, утилиту Liquibase (`liquibase*.jar`) и JDBC-драйверы (`*jdbc*.jar`) можно разместить в общем каталоге: `/package/db/bin/*.jar`
:::

:::{attention}
В качестве main файла допускается использовать файлы, соответствующие маске `[0001..0016]_changelog.(xml|yaml|json)`. 

Рекомендуется минимизировать количество создаваемых файлов main, так как их чрезмерное число может негативно повлиять на производительность.
Используйте один файл `0001_changelog.(xml|yaml|json)`, а декомпозицию файлов подключайте через `include`. 
:::

## 2 Специфика эксплуатации Liquibase

### 2.1 Версии 4.17+  

В `definitions` необходимо явно передать параметры с названиями системных таблиц через добавление параметров:
`liquibase.databaseChangelogTableName`, `liquibase.databaseChangelogLockTableName`:

   ```yaml
       definitions:
         - "liquibase.databaseChangelogTableName={{ database_change_log_custom | default('LIQ_DATABASECHANGELOG') }}"
         - "liquibase.databaseChangelogLockTableName={{ database_change_log_lock_custom | dafault('LIQ_DATABASECHANGELOGLOCK') }}"
   ```

Полный пример:

   ```yaml
       dbscripts:
          - file: "package/db/cfga.db.scripts.zip"
            url: "{{lookup('custom_vars','cfga.postgresql.spring.datasource.hikari.jdbc-url',default='url not found'}}"
            schema: "{{(cfga_custom_schema | default('ufs_cfga')) | lower}}"
            definitions:
               - "liquibase.databaseChangelogTableName={{ database_change_log_custom | default('LIQ_DATABASECHANGELOG') }}"
               - "liquibase.databaseChangelogLockTableName={{ database_change_log_lock_custom | dafault('LIQ_DATABASECHANGELOGLOCK') }}"
            dirs_include:
               - "D-PIR_20_1-00.000.001"
   ```

### 2.2 Версии 4.27+

Начиная с текущей версии и выше введена обязательная зависимость от **liquibase-core.jar**:

`Liquibase 4.27.0 is a major release: (#5709) feat: add commons-lang3 as a required dependency for core
(добавить commons-lang3 в качестве обязательной зависимости для ядра)`.

**liquibase-core.jar** необходимо размещать в дистрибутиве на одном уровне с `liquibase*.jar`.

### 2.3 Модуль LoadData

Ошибка `"Unknown change type 'loadData'. Check for spelling or capitalization errors and missing
extensions such as liquibase-commercial"` может возникать в Liquibase при использовании плагина Gradle.

Для решения проблемы нужно добавить дополнительную зависимость `com.opencsv:opencsv` (`opencsv*.jar` в ZIP-архив c утилитой Liquibase).
Она не является строго обязательной, но необходима для работы модуля LoadData.

Для версии Liquibase 4.26.0 необходимо добавить зависимый JAR:

   ```xml
   <dependencies>
      <dependency>
         <groupId>com.opencsv</groupId>
         <artifactId>opencsv</artifactId>
         <version>5.9</version>
         <scope>compile</scope>
         <exclusions>
            <exclusion>
               <groupId>commons-beanutils</groupId>
               <artifactId>commons-beanutils</artifactId>
            </exclusion>
         </exclusions>
      </dependency>
      <dependency>
         <groupId>org.apache.commons</groupId>
         <artifactId>commons-lang3</artifactId>
         <version>3.13.0</version>
         <scope>compile</scope>
      </dependency>
   </dependencies>
   ```

## 3. Шаблонизация конфигураций

:::{warning}
Шаблонизация манифестов выполняется с помощью Jinja2. Если в параметрах присутствуют дефисы (например, `test.test2-test3`), такие параметры **обязательно** необходимо обернуть в конструкцию `lookup('custom_vars','test.test2-test3')`, иначе **Ansible** воспримет дефис как знак минус.
:::

### 3.1 Источники параметров

| Что параметризуется | Источник параметров (параметризуется) | Пример как ссылаться на параметры из источника |
| --- | --- | --- |
| <репозиторий настроек сервиса на среде>/ <br> &nbsp; ◦ `conf/config/parameters/*.conf` <br><br> <дистрибутив сервиса>/ <br> &nbsp; ◦ `package/conf/distrib.yml` (секция `dbscripts`) | <репозиторий глобальных настроек среды (common)>/ <br> &nbsp; ◦ `installer/system/<...>/config/parameters/*.conf` <br><br> <репозиторий настроек сервиса на среде>/ <br> &nbsp; ◦ `conf/config/parameters/*.conf` | В случае, когда необходимо сослаться на параметр из `*.conf` файла, следует использовать конструкции вида: <br> `lookup('custom_vars', 'paramName.x.y.z')` <br><br> Вариант со значением по умолчанию: <br> `{{ lookup('custom_vars','paramName.x.y.z',default='my-def-val') }}` <br><br> Вариант, когда значением по умолчанию выступает другая переменная: <br> `{{ lookup('custom_vars','paramName.x.y.z',default=lookup('custom_vars','another.param')) }}` <br> <br> Вариант со значением по умолчанию, которое формируется из значения другой переменной: <br> `{{ lookup('custom_vars','paramName.x.y.z',default='startManager.' + lookup('custom_vars','another.param')+'.host') }}` <br><br> `*` [_Пример 1_](#-пример-1)
| | <репозиторий глобальных настроек среды (common)>/ <br> &nbsp; ◦ `ansible/common.conf.yml` <br><br> <дистрибутив сервиса>/ <br> &nbsp; ◦ `package/conf/distrib.yml` | В данном случае необходимо придерживаться общепринятых правил работы с _Ansible_ переменными и использовать стандартные плейсхолдеры вида `{{ my_var.x.y.z }}` <br><br> `**` [_Пример 2_](#-пример-2)

#### `*` Пример 1: 

**_your_parameters_file.conf:_**

```yaml
# Валидация конфигурации JMS в YAML
ufs-monitoring.validation-jms-config=true
 
# Период сбора инфраструктурных метрик
ufs-monitoring.infra.metrics.period=20s
```

Тогда в файле шаблона, где требуется использовать эти переменные, следует ссылаться на них следующим образом:

**_your_template_file.any_extension:_**

```yaml
some_jms_param: {{lookup('custom_vars', 'ufs-monitoring.validation-jms-config')}}
some_infra_param: {{lookup('custom_vars', 'ufs-monitoring.infra.metrics.period')}}
```

#### `*` Пример 2: 

**_your_parameters_file.yaml:_**

```yaml
a:
  b:
    c: value
```

**_your_template_file.any_extension:_**

```yaml
aram_reference: {{ a.b.c }}
```

### 3.2 Обработка паролей 

:::{warning}
Начиная с версии 1.7.3 продукта Platform V DevOps Tools (DOT), файл **_passwords.conf** признан устаревшим. Вместо него используйте файл
**pipeline_vault.conf/environment_vault.conf**.

Подробнее об этом в разделе [Шаблон формирования credentials из секретов HashiCorp Vault](../CDJE-hashicorp-integration/vault-conf.md).
:::

:::{important}
Значения паролей из **_passwords.conf**, **pipeline_vault.conf/environment_vault.conf** и других источников не должны содержать конструкции Jinja2 типа `{{ { {% %}`, пробелы и спецсимволы: `\`, `/`, `=`, `"`, `'`, `$`.
:::

При обращении к переменным из файлов **passwords.conf** или **_globalJDBC.conf**, имена которых содержат символ точки (`.`),
такие переменные необходимо обернуть в конструкцию `lookup('custom_vars', 'var.var.var', default='')`.
> Следует указывать существующий глобальный `url` из файла **_globalJDBC.conf**, на который ссылаются в файле **fp_name.conf** для `data sources`, создание новых ссылок при этом не требуется.

```yaml
# Список архивов БД для SQL update
dbscripts:
   - file: "package/db/oracle-db.zip"
     url: "{{ lookup('vars', 'jdbc.url') }}"
     schema: "<Прикладная схема хранения>"
     username: "{{ lookup('vars', 'jdbc.user') }}"
     password: "{{ lookup('vars', 'jdbc.password') }}"
```

Подробней об этом в разделе [Использование чувствительных данных в DB_UPDATE](db_engine.md)

### 3.3 Логические операции

Параметры из `*.conf` файлов считываются шаблонизатором как строки (в формате Java Properties).

В операторах сравнения необходимо самостоятельно конвертировать строковое значение в необходимый тип через соответствующие Ansible фильтры (такие как `" | bool"` и `" | int"`), например:

+ Проверка, установлена ли переменная в значение `true` или нет:

   ```jinja
   {% if lookup('custom_vars', 'my_param', default='false') | bool %}
   // содержание, если параметр в значении true
   {% endif %}
   ```

+ Проверка наличия переменной:

   ```jinja
   {% if lookup('custom_vars', 'my_param') is defined %}
   // содержание, если параметр определен
   {% endif %}
   ```

+ Сравнение параметра с числом:

   ```jinja
   {% if lookup('custom_vars', 'my_param', default=0) | int == 10 %}
   //
   {% endif %}
   ```

### 3.4 Конфигурационные файлы

:::{note}
В данном разделе описывается настройка конфигурационных файлов для внесения изменений в БД с использованием Liquibase.
:::

**Пререквизиты:**
1. Выполнена первичная настройка Deploy job, в том числе настроены необходимые для ее работы **Jenkins credentials** или интеграция с [**HashiCorp Vault**](../CDJE-hashicorp-integration/hashicorp-integration-setup.md).
2. В репозитории **common** в файле _subsystems.json_ выполнена настройка используемой подсистемы.

Для настройки конфигурационных файлов для внесения изменений в БД с использованием Liquibase необходимо:

1. В **common** репозитории среды в файле _environment.json_ настроить отображение необходимых опций в UI Deploy job и настройки работы функциональности;
2. В файле _common.conf.yml_ указать стендозависимые параметры;
3. В **common** репозитории среды в файле *environment_vault.conf* заполнить средоспецифичные чувствительные
   параметры (подробнее об этом в разделе [Шаблон формирования credentials из секретов HashiCorp Vault](../CDJE-hashicorp-integration/vault-conf.md)).

### 3.5 Настройка отображения необходимых опций в UI Deploy job

***environment.json*** является основным конфигурационным файлом Deploy Tools (CDJE). Данный файл располагается в **common** репозитории каждой среды и служит для включения/выключения различных функциональных возможностей CDJE и настройки его параметров.

Для запуска Liquibase скриптов используется следующий сценарий:

```json
"playbooks_fpi": {
  "DB_UPDATE": {
    "id": 1, // id — порядковый номер в списке сценариев (playbook) в меню конвейера
  }
```

### 3.6 Указание стендозависимых параметров в common.conf.yml

Пример заполнения файла **_common.conf.yml_**:

```yaml
### БД ###
DB_SCHEMA_SUFFIX: "SUFFIX"
 
# ID сегмента (PRIVATE, EMP, CORP...)
SEGMENT_ID: "SEGMENT_ID"
 
# тип стенда (DEV, MMV, IFT, PSI, PROM...)
STAND_TYPE: "STAND_TYPE"
 
SECTOR_ID: "SECTOR_ID"
 
# Максимальное время ожидания выполнения SQL скриптов в секундах
db_update_wait: 10000
 
#-------------------------------------------------------------------------------------------------
## База данных ##
## -------------------------------------------------------------------------------------------------
<...>_DB_HOST: "xxx.xxx.xxx.xxx"
<...>_DB_PORT: "1521"
<...>_DB_NAME: "PIPESTD"
<...>_PARALLEL_COUNT: 64
<...>_INITIAL_EXTENT: "64K"
<...>_DB_URL: "jdbc:oracle:thin:@xxx.xxx.xxx.xxx:1521:PIPESTD"
#-------------------------------------------------------------------------------------------------
```

:::{attention}
Для управления уровнем логирования _liquibase*.jar_ используется параметр `liquibase_loglevel_custom`.

Возможные значения параметра и их описание:
- `SEVERE` (наименее подробный) — отображаются серьезные сбои, которые могут препятствовать выполнению программы.
- `WARNING` — отображаются потенциальные проблемы при выполнении программы.
- `INFO` — отображаются информационные сообщения.
- `FINE` (или `DEBUG`) — отображаются трассировочная информация об исполнении программы и незначительные сбои.
- `OFF` — скрываются все сообщения журнала.

Обратите внимание, список может меняться в зависимости от версии _liquibase*.jar_. 
:::

:::{attention}
**Названия технические таблиц Liquibase зафиксированы**:  
`--databaseChangeLogTableName=LIQ_DATABASECHANGELOG`  
`--databaseChangeLogLockTableName=LIQ_DATABASECHANGELOGLOCK`

Для задания собственных названий технических таблиц воспользуйтесь параметрами: 
* `database_change_log_lock_custom` — устанавливает значение **databaseChangeLogLockTableName**
* `database_change_log_custom` — устанавливает значение **databaseChangeLogLockTableName**
:::
