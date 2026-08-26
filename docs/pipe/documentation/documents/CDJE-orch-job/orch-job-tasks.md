# Оркестрация. Вызов другой Jenkins Job из текущей

## Описание настроек шага вызова Jenkins Job на этом же экземпляре Jenkins

В данном примере OrchJob.json при выборе шага `Jenkins-CD-Role` запустится Jenkins Job на этом же экземпляре Jenkins, указанном в параметре `tasks.Jenkins-CD-Role.methodParams.jobPath`:

```json
   "tasks": {
      "Jenkins-CD-Role": {
         "description": "Выдача роли Jenkins-cd",
         "callMethod": "function_runJenkinsJob",
         "methodParams": {
            "jobPath": "/path/to/jenkinsJob/",
               "jobParams": [
                  {
                     "type": "stringParam",
                     "name": "type",
                     "value": "${params.type}"
                  },
                  {
                     "type": "stringParam",
                     "name": "cluster",
                     "value": "${clusterApi.replace(',','')}"
                  },
                  {
                     "type": "stringParam",
                     "name": "namespace",
                     "value": "${namespaces_fp}"
                  },
                  {
                     "type": "stringParam",
                     "name": "sa_namespace",
                     "value": "${commonSaNamespace.replace(',','')}"
                  },
                  {
                     "type": "stringParam",
                     "name": "roleName",
                     "value": "jenkins-cd"
                  }
               ]
           }
        }
```

В качестве параметров передаются значения из секции `tasks.Jenkins-CD-Role.methodParams.jobParams`.

## Описание настроек шага вызова Jenkins Job на другом экземпляре Jenkins

Для доступа на другой экземпляр Jenkins необходимо добавить логин и пароль (токен) для доступа к Jenkins в Vault и описать строку доступа к реквизитам в секции `commonParams`:

```json
   "commonParams":{
      "jenkinsToken": "hashicorp:vaultCredName:path:secretName"
   },
```  

В параметре `tasks.Jenkins-CD-Role.methodParams.jenkinsCredsName` необходимо добавить ссылку на параметр, описанный выше:

```json
"tasks": {
      "Jenkins-CD-Role": {
        "description": "Выдача роли Jenkins-cd",
        "callMethod": "function_runJenkinsJob",
        "methodParams": {
            "jenkinsCredsName": "${params.jenkinsToken}",
            "jobPath": "https://absolute/url/to/jenkinsJob/",
            "jobParams": [
                {
                    "type": "stringParam",
                    "name": "type",
                    "value": "${params.type}"
                },
                {
                    "type": "stringParam",
                    "name": "cluster",
                    "value": "${clusterApi.replace(',','')}"
                },
                {
                    "type": "stringParam",
                    "name": "namespace",
                    "value": "${namespaces_fp}"
                },
                {
                    "type": "stringParam",
                    "name": "sa_namespace",
                    "value": "${commonSaNamespace.replace(',','')}"
                },
                {
                    "type": "stringParam",
                    "name": "roleName",
                    "value": "jenkins-cd"
                }
            ]
      }
    }
```

В параметре `tasks.Jenkins-CD-Role.methodParams.jobPath` указывается полный URL для Jenkins Job, которую необходимо запустить.
В качестве параметров передаются значения из секции `tasks.Jenkins-CD-Role.methodParams.jobParams`.

После запуска будет выполнено ожидание запуска удаленной Jenkins Job.
Если запускаемая Jenkins Job завершится со статусом **FAILURE**, то в текущий лог будет выведено сообщение об ошибке со ссылкой на лог с ошибкой.
