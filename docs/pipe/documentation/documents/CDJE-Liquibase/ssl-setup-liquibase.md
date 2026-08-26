# Настройка SSL при выполнении скриптов миграции БД (Liquibase)

> Доступно начиная с версии Platform V DevOps Tools (DOT) 1.7.7.

## Реализация возможности настройки SSL между серверами приложений и серверами БД для фронтенд-сервисов

В данной инструкции рассматривается работа с двумя видами БД:

Вид БД | JDBC URL начинается с
--- | ---
PostgreSQL | `jdbc:postgresql:`
Oracle | `jdbc:oracle:`

Для реализации возможности настройки SSL для подключения БД необходимо настроить сертификат в DOT одним из способов:

1. Объявить сертификаты шлюза:
    * в pipeline_vault.conf объявить секреты `gateway_client_cer`, `gateway_client_key`, `gateway_client_keystore`
      (подробнее об этом в
      инструкции [Шаблон формирования credentials из секретов HashiCorp Vault](../CDJE-hashicorp-integration/vault-conf.md)).

    * или в environment.json в блоке credentials: `gatewayClientCer`, `gatewayClientKey`, `gatewayClientKeystore`
      (подробнее об этом в
      инструкции [Доступ к сертификатам шлюза в Ansible](../CDJE-hashicorp-integration/ansible-gateways.md)).
2. Воспользоваться конфигурационным файлом *ssl.conf* и указать параметры с путями к хранилищам ключей:
    * `ssl.jdbc.KeyStoreFromFile`, указывающим путь к хранилищу с закрытым ключом;
    * `ssl.jdbc.TrustStoreFromFile`, указывающим путь к хранилищу доверенных сертификатов.
    * в файле *pipeline_vault.conf* или *environment_vault.conf* должны быть указаны пароли к хранилищам ключей, где:
        + `ssl.jdbc.keyStorePassword` – пароль от хранилища с закрытым ключом;
        + `ssl.jdbc.trustStorePassword` – пароль от хранилища доверенных сертификатов.

Для поддержки работы с SSL выдвигаются требования к JDBC URL соединения Liquibase.
Администраторы стендов должны учитывать эти требования в задаваемых настройках.

+ В случае, если тип используемой БД – **PostgreSQL**:  
  JDBC URL для БД PostgreSQL должен иметь следующие параметры:
  `ssl=true&sslmode=require&sslfactory=org.postgresql.ssl.DefaultJavaSSLFactory`

+ В случае если тип используемой БД – **Oracle**:  
  JDBC URL должен быть в формате TNS и содержать параметр `(PROTOCOL=TCPS)`.

Пример:  
`jdbc:oracle:thin:@(DESCRIPTION=(ADDRESS=(PROTOCOL=TCPS)(PORT=2521)(HOST=tklid-core00272.<host-name>))(CONNECT_DATA=(SERVICE_NAME=B2UKO)))`

Таким образом, если в JDBC URL содержится подстрока `ssl=true` или подстрока `(PROTOCOL=TCPS)`, необходимо
валидировать параметры и устанавливать переменную окружения **JAVA_TOOL_OPTIONS**.

:::{attention}
Для корректной работы на исполняемом узле (node) должна быть установлены OpenJDK, Liquibase и драйвер для базы данных Oracle JDBC версий, указанных
в [системных требованиях компонента Deploy tools (CDJE)](../about/system-requirements.md).
Обратите внимание, что Liquibase версии 3.5 не поддерживает обработку TCPS.
:::
