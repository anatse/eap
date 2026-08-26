# Пример управляемого выбора скриптов модели для СУБД PostgreSQL и Oracle

Мультимодельная СУБД - это единая система управления базами данных, которая поддерживает и интегрирует в себе несколько различных моделей баз данных (в данном случае PostgreSQL и Oracle).

Пример организации описания `dbscripts` для поддержки мультимодельной СУБД:

```yaml
# Организация дистрибутива для поддержки мультимодельной СУБД. 
dbscripts: "{{ lookup('vars', 'dbscripts_postgresql') if ( postgresql | default(false) ) else lookup('vars', 'dbscripts_oracle') }}"


dbscripts_oracle:
  - file: "package/db/db-oracle.zip"
    url: "{{ DB_URL }}"
    schema: "{{ DB_SCHEMA + DB_SCHEMA_SUFFIX }}"
    no_db_suffix: true
    username: "{{ DB_ADMIN }}"
    password: "{{ DB_PASS }}"
    definitions:
      - "oracle_suffix={{ DB_SCHEMA_SUFFIX }}"
      - "block_id={{ NODE_PATH }}"
      
dbscripts_postgresql:
  - file: "package/db/security-db-postgresql.zip"
    url: "{{ lookup('custom_vars', 'app.spring.datasource.hikari.jdbc-url', default='url not found') }}"
    schema: "{{(custom_schema | default('ext')) | lower}}"
    username: "{{lookup('vars','jdbc.postgres-liquibase.username')}}"
    password: "{{lookup('vars','jdbc.postgres-liquibase.password')}}"
    definitions:
      - "block_id={{ NODE_PATH }}"
      - "tablespace_seed={{custom_tablespace_seed | default('ts_data')}}"
      - "index_seed={{custom_index_seed | default('ts_idx')}}"
  - file: "package/db/db-postgresql-ddl-distributed.zip"
    url: "{{ lookup('custom_vars', 'app.spring.datasource.hikari.jdbc-url' | default('url not found')) }}"
    schema: "{{(custom_schema_ddl | default('ext-ddl')) | lower}}"
    username: "{{lookup('vars','jdbc.postgres-liquibase.username')}}"
    password: "{{lookup('vars','jdbc.postgres-liquibase.password')}}"
    definitions:
      - "block_id={{ NODE_PATH }}"
      - "tablespace_seed={{custom_tablespace_seed | default('ts_data')}}"
      - "index_seed={{custom_index_seed | default('ts_idx')}}"

```

Наборы скриптов в **_distrib.yml_** можно переключать на стенде с помощью параметров, указанных в файле **_custom_property.conf.yml_**:
+ В дистрибутив добавляется конфигурационный файл **_custom_property.conf.yml_**, который при миграции дистрибутива единожды загружается в репозиторий приложения.
+ В этом файле прописывается переменная, выступающая в роли переключателя.

Пример заполнения файла **_custom_property.conf.yml_**:

```yaml
postgresql: true
```
