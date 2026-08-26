# TLS: Настройка credentials в Jenkins

1. Генерация закрытого ключа и запрос сертификата.

    Для того чтобы заполнить поле `subject` в запросе необходимо указать **Distinguished Name** (DN). При создании запроса утилитой **openssl DN** следует передать в параметр `-subj` в формате: 
   + `/parameter1=значение/parameter2=значение`

    | Название параметра   | Параметр                                                      | Описание                   | Пример                             | 
    | -------------------- | ------------------------------------------------------------- | -------------------------- | ---------------------------------- |
    | _commonName_         | **CN**                                                        | –                          | `C-JenkinsCDPPROM`                 | 
    |                      | Тип сертификата (**C**-клиентский, **S**-серверный), 1 символ | `C`                        |                                    |
    |                      | Идентификатор сервиса для которого выпущен сертификат         | `JenkinsCDPPROM`           |                                    |
    | _organizationUnit_   | **OU**                                                        | Наименование подразделения | `EFS`                              |
    | _countryName_        | **C**                                                         | Код страны (2 символа)     | `RU`                               |
    | | | | |
    | _distinguished name_ | **DN**                                                        | Полное имя сертификата     | `/CN=C-JenkinsCDPPROM/OU=EFS/C=RU` | 

    ```yaml
    openssl req -new -newkey rsa:2048 -nodes -keyout jenkins.key -out jenkins.csr -subj /CN=C-nlb-jenkins/OU=<...>/C=<...>
    # jenkins-slave.key — имя файла закрытого ключа клиента
    # jenkins-slave.csr — имя файла запроса клиентского сертификата
    # subj — см. правила формирования DN выше
    ```

    > Пример команды для Windows Git Bash:
    > + `openssl req -new -newkey rsa:2048 -nodes -keyout jenkins.key -out jenkins.csr -subj //C=C/CN=C-nlb-jenkins/OU=<...>/C=<...>`

2. Выпуск клиентского сертификата и получение цепочки сертификатов УЦ.

   Полученный на первом шаге запрос на сертификат необходим для выпуска клиентского сертификата.
   > Для внутренних сотрудников, использующих Service Manager, пример заявки на выпуск сертификата — ЗНО0087090687). Сгенерированный файл запроса **_jenkins.csr_** прикладывается к заявке в HP SM, созданной следующим образом:
   > + 01\. Процессы управления → 07\. Управление запросами на обслуживание → 02\. Создать Запрос на обслуживание.
   >
   > В новой заявке заполняются следующие поля:  
   > **Общее:**  
   >
   > | Категория объекта | Сервис другого ОП                                                                                                                                                                                                                                                     |
   > | ----------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | 
   > | Объект            | Изготовление средств криптографической защиты (СКЗ) для Клиентов и сотрудников Банка (CI00415864)                                                                                                                                                                     |
   > | Тема              | Нестандартный ЗНО                                                                                                                                                                                                                                                     |
   > | Информация        | `Прошу выпустить сертификат в формате PEM промышленным центром сертификации и приложить цепочку сертификатов УЦ.` <br><br> ⚠️ Для тестовых сред: <br> `Прошу выпустить сертификат в формате PEM тестовым центром сертификации и приложить цепочку сертификатов УЦ.`  |

3. Убедиться, что сертификаты в формате PEM. В противном случае сконвертировать утилитой **_openssl_** (проверить формат можно, открыв файл сертификата в текстовом редакторе).
    > Просмотр содержимого хранилища сертификатов в PEM формате:
    > `openssl x509 -text -inform PEM -in keystore.crt`

    > **Пример сертификата в формате PEM:**

    ```text
    -----BEGIN CERTIFICATE-----
    MIIDfTCCAmWgAwIBAgIUOdYmCe1Sa6tW0yg4ndVX6LKsEYcwDQYJKoZIhvcNAQEL
    BQAwTjELMAkGA1UEBhMCUlUxDzANBgNVBAgMBk1vc2NvdzEMMAoGA1UECgwDU0JU
    MQwwCgYDVQQLDANFRlMxEjAQBgNVBAMMCXRlc3Qtcm9vdDAeFw0yMDA2MTAxNTI0
    MjZaFw0yMjExMjcxNTI0MjZaME4xCzAJBgNVBAYTAlJVMQ8wDQYDVQQIDAZNb3Nj
    b3cxDDAKBgNVBAoMA1NCVDEMMAoGA1UECwwDRUZTMRIwEAYDVQQDDAl0ZXN0LXJv
    b3QwggEiMA0GCSqGSIb3DQEBAQUAA4IBDwAwggEKAoIBAQDV6g1rrTeLMMEKuUj6
    9nBHSP9Tqy17HnrNHF3FVJVB0M0Zd4l39z8kKYR5rtteT1LdhC+zpmtkzvRMARcq
    4QSw6mYzesqK7eE9MpJZxx3TnyjVjWQ6krsSAJcjvgPqaSNalzdTMuy63NcRgPV/
    36hKGalwnzXFGjcs8TizXkjOg7Q6Sux5MPbp1nlo2OoRPF/QiNTlcTrXnYznde4m
    lNsNMLKIFznPKq+p/aQbFF94K3hDXF+kju+RJ0lbxkQpSWEicaJqcucm/Uq9KMql
    G0GpvPu6unGuN+7SSx8IgKnyrCUOPCiFp0IXDVZ5b/Y5mqh+uq8s9Z4BSl6jmfxZ
    TuRbAgMBAAGjUzBRMB0GA1UdDgQWBBQxztHJLEGauUSbzTPjnwpEzujWdzAfBgNV
    HSMEGDAWgBQxztHJLEGauUSbzTPjnwpEzujWdzAPBgNVHRMBAf8EBTADAQH/MA0G
    CSqGSIb3DQEBCwUAA4IBAQBPZY2kFKQh697Gqn38LHkhWOm8zT7xif/SUbhPYX/M
    xHxLkoyh+GyZ3eLquQckdVnaFOEnYcmkLKtkzqYQq2TOklzoxR3/MPEnUm9ZGRxy
    QM6MDKiDBnEvapujABQi0UiPfSdVDiyITatpizZHMWWje6jsTROz4oeqDjjjoSkS
    mdc1LjDpspAgJSMpBN1jkWPJp/TwkI+RwCpL5QR1fzYAYIjaT+5nXsPmOv8W6Nr3
    QcFlF29oBMXw9f8HtrUYbQE5+dZ3fw7P9+0tdYtxTgasOzPttN8RrcwW0eKzvjoD
    7ojvkCaACozpp4mSavnjC5cc+6nkynZw9SdJmoX+w5Zw
    -----END CERTIFICATE-----
    ```
  
   > **Пример сертификата в формате DER — Бинарный формат:**

    ```text
    0▒}0▒e▒9*▒H▒▒   ▒Rk▒V▒(8▒▒W責▒0
    0N1
    U  0    URU10
    Moscow1
           0
    U
     
    <...>1
        0
    U
     
     EFS10U
    221127152426Z0N1t0
    U               0       URU10
    Moscow1
           0
    U
     
    <...>1
        0
    U
     
     EFS10U
    ▒0▒     *▒H▒▒root0▒"0
    k▒7▒0▒
    Vyo▒9▒▒~▒▒,▒▒J^▒▒▒YN▒[▒S0Q0U1▒▒▒,A▒▒D▒▒3▒▒L*▒▒▒f3zʊ▒▒=2▒Y▒ӟ(Սd:▒▒▒#▒▒i#Z▒7S2▒▒▒▒▒ߨJ▒p▒5▒7,▒8▒^H΃▒:J▒y0▒▒▒yh▒▒<_Ј▒▒q:ם▒▒u▒&▒▒
    D▒▒▒w0U#0▒1▒▒▒,A▒▒D▒▒3▒
    D▒▒▒w0U▒*▒H▒▒
    ▒Oe▒▒▒!▒▒ƪ}▒,y!X▒▒>▒▒▒Q▒Oa▒▒|K▒▒▒▒l▒▒▒▒$uY▒▒'aɤ,▒dΦ▒dΒ\▒▒▒0▒'RoYr@Ό
                                                                       ▒▒q/j▒▒"▒H▒}'U,▒M▒i▒6G1e▒{▒▒M▒⇪8▒)▒▒5.0鲐 %#)▒c▒cɧ▒𐏑▒*K▒u6`▒▒O▒g^▒▒:▒▒▒▒A▒eoh▒▒▒▒▒▒m9▒▒w▒▒▒-u▒qN▒;3▒▒▒▒▒⳾:▒▒&▒
    ▒駉▒j▒▒
           ▒▒▒▒▒vp▒'I▒▒▒Öp
    ```
      
4. Создание хранилище доверенных сертификатов.

   На данном этапе, для того чтобы создать хранилище доверенных сертификатов, необходимо поместить в них цепочку сертификатов УЦ, выдавшего клиентский сертификат (см. шаг `2.`). <br> 

    **`⚠️ Важен порядок расположения сертификатов в хранилище:`**
    
    + В готовом хранилище цепочка сертификатов должна лежать в следующем порядке:

        ```text
        1. Сертификат УЦ которым подписан клиентский сертификат
        2. Корневой сертификат которым подписан сертификат УЦ
        ```

      По умолчанию просмотреть цепочку сертификатов можно в соответствующей утилите используемой операционной системы или с помощью команды: `openssl x509 -text -inform PEM -in keystore.crt`.
   
   > ◦ Количество сертификатов может отличаться в различных средах.  
   > ◦ Порядок сертификатов во вводимой команде важен (см. описание выше):
`cat CA.pem ROOT.pem > keystore.crt`

5. Добавление secret(s) в Jenkins credentials.

    | Credentials ID            | Вид         | Значение                                                             |
    | ------------------------- | ----------- | -------------------------------------------------------------------- |
    | _gateway_client_cer_      | Secret file | Файл сертификата клиента                                             |
    | _gateway_client_key_      | Secret file | Файл закрытого колюча клиента                                        |
    | _gateway_client_keystore_ | Secret file | Файл хранилища доверенных сертификатов (хранит цепочку сертификатов) |

    > С учетом текущей инсталляции (выделенный Jenkins для клиента) – ключи и сертификаты размещаются в Global Credentials.

6. Добавление **credentials** в конфигурационный файл **_environment.json_**.

    Данный шаг осуществляется путем добавления следующего блока в файл _environment.json_:

    ```json
    "credentials": {
        "gatewayClientCer": "gateway_client_cer",
        "gatewayClientKey": "gateway_client_key",
        "gatewayClientKeystore": "gateway_client_keystore"
    }
    ```

***

Правку адреса сервисов импорта в файле _common.conf.yml_, можно осуществить указав протокол `https`. Если протокол указан `https`, то пайплайн автоматически для загрузчиков использует `MTLS` с созданными на предыдущих шагах сертификатами.
   
    