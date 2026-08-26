# Развертывание компонента Deploy tools (CDJE)

## Назначение

В документе представлены варианты развертывания компонента Deploy tools (CDJE).

## Диаграмма развертывания

### Вариант развертывания без HashiCorp Vault

```{uml}
@startuml

left to right direction

node "KTC" #FA8072 {
package "SPO"  {
agent "Sginx/Nginx"
agent "WAS"
agent "Kubernetes/OpenShift"
}
}

node "Jenkins" #FFA500 {
component "Service job"
component "Deploy job"
component "Security job"
component "AutoTest job"
component "Orchestration job"
component "Scheduler job"
}

Jenkins --> KTC: SSH

node "Nexus registry" as NR #ADD8E6 {
agent "Nexus CI (плагины)" as CI
}

NR <-- Jenkins: HTTPS

node "Nexus" #FA8072 {
agent "Дистрибутив приложения 1" as F1
agent "Дистрибутив приложения 2" as F2
component "Common"
component "Migration"
component "merge-maven-plugin" as plugin
}

Jenkins --> Nexus: HTTPS

node "Bitbucket" #ADD8E6 {
package "Проектная область solution" as S1 {
component "pipeline_scripts"
component "ansible_scripts"
}
package "Проектная область стенда" as S2 {
component "common"
component "pipeline"
component "repo"
}
}

Jenkins --> Bitbucket: SSH

node "Kubernetes/OpenShift" as KO #ADD8E6 {
agent "Пространство 1" as P1
agent "Пространство 2" as P2
}

KO <-- Jenkins: HTTPS


@enduml
```


### Вариант развертывания с HashiCorp Vault

```{uml}
@startuml

left to right direction

node "KTC" #FA8072 {
package "SPO"  {
agent "Sginx/Nginx"
agent "WAS"
agent "Kubernetes/OpenShift"
agent "HashiCorp Vault"
}
}

node "Jenkins" #FFA500 {
component "Service job"
component "Deploy job"
component "Security job"
component "AutoTest job"
component "Orchestration job"
component "Scheduler job"
}

Jenkins --> KTC: SSH

node "Nexus registry" as NR #ADD8E6 {
agent "Nexus CI (плагины)" as CI
}

NR <-- Jenkins: HTTPS

node "Nexus" #FA8072 {
agent "Дистрибутив приложения 1" as F1
agent "Дистрибутив приложения 2" as F2
component "Common"
component "Migration"
component "merge-maven-plugin" as plugin
}

Jenkins --> Nexus: HTTPS

node "Bitbucket" #ADD8E6 {
package "Проектная область solution" as S1 {
component "pipeline_scripts"
component "ansible_scripts"
}
package "Проектная область стенда" as S2 {
component "common"
component "pipeline"
component "repo"
}
}

Jenkins --> Bitbucket: SSH

node "Kubernetes/OpenShift" as KO #ADD8E6 {
agent "Пространство 1" as P1
agent "Пространство 2" as P2
}

KO <-- Jenkins: HTTPS


@enduml
```
