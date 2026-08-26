# Настройка settings.xml

## Общие сведения

У ряда пользователей DOT на промышленных стендах возникает проблема из-за необходимости передачи дополнительных HTTP заголовков для выгрузки артефактов из Maven репозиториев Nexus.
Для решения этой проблемы в DOT была добавлена функциональность настройки HTTP заголовков для CLI Maven, используемого для выгрузки артефактов из Maven репозиториев Nexus.

Поиск шаблона settings.xml выполняется в следующих источниках в указанном порядке приоритета:

1. **В корне конфигурационной директории Git-репозитория:** поиск производится в корне конфигурационной директории Git-репозитория, который содержит общие стендозависимые параметры.
2. **В корне пользовательского репозитория:** если установлен флаг `"useExternalResources": true`, поиск шаблона settings.xml будет производиться в корне пользовательского репозитория, который содержит неизменяемые общие стендозависимые параметры. Должна быть настроена выгрузка репозитория в рабочее пространство Jenkins в директорию common.
3. **В Jenkins (Config File provider plugin):** settings.xml может быть предоставлен через плагин Config File Provider в Jenkins по идентификатору, указанному в параметре `mavenSettingsJenkinsConfigID` в environment.json. Необходимо добавить settings.xml в конфигурационные файлы Jenkins с идентификатором параметра `mavenSettingsJenkinsConfigID`.
4. **В Git-репозитории с кодом DevOps Tools:** для обратной совместимости, шаблон settings.xml также может быть найден в Git-репозитории с кодом DevOps Tools.

Поиск шаблона settings.xml осуществляется согласно вышеперечисленному порядку/приоритету, и используется первый найденный в источниках шаблон.

## Пример настройки environment.json и шаблона settings.xml

В процессе шаблонизации файла settings.xml, контекст шаблонизации включает следующие элементы:

- Список сценариев, выбранных пользователем в UI Jenkins.
- environment.json (за исключением секции `credentials`).

**Пример настройки environment.json:**

```
{
    ...
    "mavenSettingsJenkinsConfigID": "cdje-maven-settings",
    "deployStages": ["OPENSHIFT_DEPLOY"],
    "dryRunStages": ["MIGRATION_FP_CONF"],
    "mavenArtifactsUrls": ["https://host1:port", "https://host2:port"],
    "mavenPluginsUrls": ["https://pluginRepoHost1:port", "https://pluginRepoHost2:port"]
    ...
}
```

В environment.json вводится новый необязательный параметр `dryRunStages` - массив со списком сервисных сценариев. При выборе этих сценариев, при вызовах CLI Maven, будет добавлен HTTP заголовок X-SERVICE-STAGES. Вводится необязательный параметр `mavenSettingsJenkinsConfigID`, который следует указывать в случае использования settings.xml из конфигурационных файлов Jenkins.

**Пример настройки шаблона settings.xml:**

```xml
<?xml version="1.0" encoding="UTF-8"?>
<settings xmlns="http://maven.apache.org/SETTINGS/1.0.0"
          xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
          xsi:schemaLocation="http://maven.apache.org/SETTINGS/1.0.0 http://maven.apache.org/xsd/settings-1.0.0.xsd">
    <pluginGroups>
    </pluginGroups>

    <proxies>
    </proxies>

    {% if deployStages is defined and deployStages|length > 0 %}
        {% set deployStages = deployStages %}
    {% else %}
        {% set deployStages = [["WAS_FPI_DEPLOY"],["OPENSHIFT_DEPLOY"],["ELASTICSEARCH_PLUGIN"],["OPENSHIFT_INGRESS_EGRESS_DEPLOY"],["VM_DEPLOY"]] %}
    {% endif %}

    {% if dryRunStages is defined and dryRunStages|length > 0 %}
        {% set dryRunStages = dryRunStages %}
    {% else %}
        {% set dryRunStages = [["DRY_RUN"],["MIGRATION_FP_CONF"],["FP_CONF_CHECK"],["MIGRATION_ELASTICSEARCH_CONF"]] %}
    {% endif %}

    {% set playbooks = jobParams.steps %}

    {% set headers = {'header': {"X-EFS-JOB":"Service"}} %}

    {% if dryRunStages[0] is iterable and dryRunStages[0] is not string %}
        {% for dryRunStage in dryRunStages %}
        {% set intersection = [] %}
            {% for item in dryRunStage %}
                {% if item in playbooks %}
                    {% set _ = intersection.append(item) %}
                {% endif %}
            {% endfor %}
            {% if intersection|sort == dryRunStage|sort and intersection|length > 0 %}
                {% set _ = headers.update({'header': {"X-SERVICE-STAGES":"true"}}) %}
            {% endif %}
        {% endfor %}
    {% else %}
    {% set intersection = [] %}
        {% for playbook in playbooks %}
            {% if playbook in dryRunStages %}
                {% set _ = intersection.append(playbook) %}
            {% endif %}
        {% endfor %}
        {% if intersection|sort == dryRunStages|sort %}
            {% set _ = headers.update({'header':{"X-SERVICE-STAGES":"true"}}) %}
        {% endif %}
    {% endif %}

    {% if deployStages[0] is iterable and deployStages[0] is not string %}
        {% for deployStage in deployStages %}
        {% set intersection = [] %}
            {% for item in deployStage %}
                {% if item in playbooks %}
                    {% set _ = intersection.append(item) %}
                {% endif %}
            {% endfor %}
            {% if intersection|sort == deployStage|sort and intersection|length > 0 %}
                {% set _ = headers.update({'header': {"X-EFS-JOB": "Deploy"}}) %}
            {% endif %}
        {% endfor %}
    {% else %}
    {% set intersection = [] %}
        {% for playbook in playbooks %}
            {% if playbook in deployStages %}
                {% set _ = intersection.append(playbook) %}
            {% endif %}
        {% endfor %}
        {% if intersection|sort == deployStages|sort %}
            {% set _ = headers.update({'header':{"X-EFS-JOB": "Deploy"}}) %}
        {% endif %}
    {% endif %}


    <servers>
        {% for key,value in mavenPluginsUrls.items() %}
        <server>
            <id>plugins_{{key}}</id>
            <username>${env.M2_USER1}</username>
            <password>${env.M2_PASS1}</password>
            <configuration>
                <timeout>${env.TIMEOUT}</timeout>
                <httpConfiguration>
                    <all>
                        <useDefaultHeaders>false</useDefaultHeaders>
                        <headers>
                            {% for key,value in headers.header.items() %}
                            <property>
                                <name>{{ key }}</name>
                                <value>{{ value }}</value>
                            </property>
                            {% endfor %}
                        </headers>
                    </all>
                </httpConfiguration>
            </configuration>
        </server>
        {% endfor %}


        {% for key,value in mavenArtifactsUrls.items() %}
        <server>
            <id>repos_{{key}}</id>
            <username>${env.M2_USER1}</username>
            <password>${env.M2_PASS1}</password>
            <configuration>
                <timeout>${env.TIMEOUT}</timeout>
                <httpConfiguration>
                    <all>
                        <useDefaultHeaders>false</useDefaultHeaders>
                        <headers>
                            {% for key,value in headers.header.items() %}
                            <property>
                                <name>{{ key }}</name>
                                <value>{{ value }}</value>
                            </property>
                            {% endfor %}
                        </headers>
                    </all>
                </httpConfiguration>
            </configuration>
        </server>
        {% endfor %}
    </servers>

    <profiles>
        <profile>
            <id>default</id>
            <activation><activeByDefault>true</activeByDefault></activation>
            <pluginRepositories>
                {% for key,value in mavenPluginsUrls.items() %}
                <pluginRepository>
                    <id>plugins_{{key}}</id>
                    <url>{{value}}</url>
                </pluginRepository>
                {% endfor %}
                <!--  Игнорируем центральный репозиторий maven  -->
                <pluginRepository>
                    <id>central</id>
                    <name>Default Repository</name>
                    <layout>default</layout>
                    <url>https://repo1.maven.org/maven2</url>
                    <releases>
                        <enabled>false</enabled>
                    </releases>
                    <snapshots>
                        <enabled>false</enabled>
                    </snapshots>
                </pluginRepository>
            </pluginRepositories>

            <!--  Адреса Nexus репозиториев с артефактами  -->
            <repositories>
                {% for key,value in mavenArtifactsUrls.items() %}
                <repository>
                    <id>repos_{{key}}</id>
                    <url>{{value}}</url>
                    <releases>
                        <enabled>true</enabled>
                        <updatePolicy>always</updatePolicy>
                    </releases>
                </repository>
                {% endfor %}
                <!--  Игнорируем центральный репозиторий maven  -->
                <repository>
                    <id>central</id>
                    <name>Default Repository</name>
                    <layout>default</layout>
                    <url>https://repo1.maven.org/maven2</url>
                    <releases>
                        <enabled>false</enabled>
                    </releases>
                    <snapshots>
                        <enabled>false</enabled>
                    </snapshots>
                </repository>
            </repositories>
        </profile>
    </profiles>
</settings>
```

В текущей реализации шаблона settings.xml:
1. Если был выбран сценарий из группы `deployStages`, значение заголовка будет следующим: `X-EFS-JOB: Deploy`.
2. Если был выбран сценарий из группы `dryRunStages`, значение заголовка будет следующим: `X-SERVICE-STAGES: true`.
3. Если выбранные сценарии присутствуют и в `deployStages` и в `dryRunStages`, значение заголовка будет следующим: `X-EFS-JOB: Deploy`.
4. При выборе сценариев, которые не входят ни в `deployStages`, ни в `dryRunStages`, значение заголовка будет следующим: "X-EFS-JOB: Service".

Например, если пользователь выбрал сценарий MIGRATION_FP_CONF, с учетом контекста шаблонизации, описанного выше, в результате шаблонизации settings.xml будет сконфигурирована передача заголовка `X-SERVICE-STAGES: true`.
Если пользователь выбрал сценарии MIGRATION_FP_CONF и OPENSHIFT_DEPLOY, в результат шаблонизации settings.xml будет сконфигурирована передача заголовка `X-EFS-JOB: Deploy`. 

## Гибкие сценарии (playbooks) и заголовки HTTP

В процессе работы DOT может использоваться механизм гибких сценариев (playbooks), который может влиять на выставление HTTP заголовков. Более подробно про гибкие сценарии (playbooks) можно прочитать в разделе [Установка при помощи утилиты kubectl](../CDJE-deployment/CDJE-deploy-to-k8s/R1.3-kubectl-deploy.md).

**Принцип работы гибких сценариев (playbooks)**

Гибкие сценарии (playbooks) — это сценарии, которые могут содержать в себе вложенные (nested) сценарии. Например, при запуске сценария (playbook) `KUBERNETES_INSTALL`, он может быть преобразован в набор конкретных сценариев (playbooks), таких как:
`OPENSHIFT_INGRESS_EGRESS_DEPLOY_KUBECTL`, 
`OPENSHIFT_DEPLOY_FP_KUBECTL`.

Это поведение фиксируется в логах, где в параметрах `jobParams` отсутствует первоначальный сценарий (playbook) `KUBERNETES_INSTALL`, но вместо него появляются конкретные сценарии (playbooks), которые были обозначены в секции `playbooks_flexible` в файле environment.json. 

Пример лога:
```
[playbooks] Набор плейбуков в deployStages: [[OPENSHIFT_DEPLOY], [NGINX_DEPLOY], [OPENSHIFT_INGRESS_EGRESS_DEPLOY], [SERVICE_GW_IN_UPGRADE], [SERVICE_GW_IN_INSTALL], [KUBERNETES_INSTALL]]
[playbooks] Набор плейбуков в jobParams: [OPENSHIFT_INGRESS_EGRESS_DEPLOY_KUBECTL, OPENSHIFT_DEPLOY_FP_KUBECTL]
```
**Влияние на заголовки HTTP**

В случае гибких сценариев (playbooks), таких как `KUBERNETES_INSTALL`, первоначальный сценарий (playbook) может не фигурировать в параметрах `jobParams`, так как он распадается на составные сценарии (playbooks). В приведенном примере, если `KUBERNETES_INSTALL` входит в `deployStages`, но в `jobParams` после преобразования будут только `OPENSHIFT_INGRESS_EGRESS_DEPLOY_KUBECTL` и `OPENSHIFT_DEPLOY_FP_KUBECTL`, заголовок `X-EFS-JOB: Deploy` будет выставлен на основании исходного сценария (playbook), так как он является частью `deployStages`.

## Составные сценарии (playbooks) и заголовки HTTP

Составные сценарии — это сценарии, которые объединяют несколько вложенных сценариев (playbooks) в один общий для удобства выполнения. Они позволяют запускать комплексные наборы действий одной галочкой в интерфейсе.
Более подробно про составные сценарии (playbooks) можно прочитать в разделе [Инструкция по созданию агрегированных сценариев развертывания](../CDJE-pipeline-guides/nested_playbooks_guide.md).

**Влияние на заголовки HTTP для составных сценариев**

Пример настройки составного сценария (playbook):
```
"INVOKE_FP_AND_SMOKES": {
"id": 22,
"nestedPlaybooks": ["FP_CONF_CHECK", "WAS_SMOKE"]
}
```

Заголовок в случае составных сценариев (агрегированных сценариев) выставляется на основании совпадений с вложенными сценариями, которые выполняются в рамках агрегированного. Например, если выбран агрегированный сценарий `INVOKE_FP_AND_SMOKES`, и он указан в `deployStages`, то заголовок не будет определен как `X-EFS-JOB: Deploy`, потому что сценарий `INVOKE_FP_AND_SMOKES` не является исполняемым сценарием, а лишь объединяет другие.

Однако, если вложенный сценарий, такой как `FP_CONF_CHECK`, указан в `deployStages`, то заголовок будет определен как `X-EFS-JOB: Deploy`, так как он напрямую соответствует сценарию развертывания. Таким образом, заголовок определяется на уровне отдельных вложенных сценариев, а не агрегированного сценария в целом.
